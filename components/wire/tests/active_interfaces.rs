use mrc_wire_artifact::artifact;
use mrc_wire_context::context;
use mrc_wire_knowledge::policy;
use mrc_wire_session::{state, run};
use mrc_wire_knowledge::understanding;
use mrc_wire_shell::tool_exec;
use mrc_discovery_protocol::validation::Validate;
use serde_json::{json,Value};
fn envelope(operation:&str,input:Value)->Value {
 json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":operation,"input":input,"config":{"database_path":"/tmp/store.sqlite"}})
}
#[test]
fn storage_owners_and_callers_reject_the_same_invalid_requests() {
 for version in [0,2] {
  let mut v=envelope("document_get",json!({"document_id":"doc","revision":1})); v["version"]=json!(version);
  assert!(policy::Request::parse(v).is_err());
 }
 assert!(policy::Request::parse(envelope("document_get",json!({"document_id":"doc","revision":1}))).is_ok());
 assert!(policy::Request::parse(envelope("document_get",json!({"document_id":"doc","revision":0}))).is_err());
 assert!(state::Request::parse(envelope("interaction_record",json!({"input":null,"execution":null}))).is_ok());
 assert!(state::Request::parse(envelope("interaction_record",json!({"input":null}))).is_err());
 assert!(state::Request::parse(envelope("history_read",json!({"scope_id":"scope","after_ordinal":3,"through_ordinal":2,"limit":100}))).is_err());
 let mut v=envelope("current",json!({"scope_id":"scope","understanding_type":"consolidation"}));
 assert!(understanding::Request::parse(v.clone()).is_ok());v["error_socket"]=Value::Null;
 assert!(understanding::Request::parse(v).is_err());
 assert!(understanding::Request::parse(envelope("publish",json!({"scope_id":"scope","understanding_type":"consolidation","expected_revision":0,"content":"opaque text","coverage":{"through_ordinal":1}}))).is_err());
}
#[test]
fn historical_evidence_is_preserved_without_current_conversation_interpretation() {
 let interaction=json!({"actor":{"kind":"user"},"id":"old","scope_id":"scope","ordinal":1,"input":null,"execution":{},"lifecycle":"settled","outcome":"completed","conversation":[{"role":"assistant","content":"old shape"}],"response":"reply","legacy":{"admission_id":"old"},"created_at":"now","finalized_at":null,"evidence":[]});
 let result=state::interaction_result(json!({"interaction":interaction.clone()})).unwrap();
 assert_eq!(serde_json::to_value(result.interaction).unwrap(),interaction);
 let mut invalid=interaction;invalid["legacy"]=Value::Null;
 assert!(state::interaction_result(json!({"interaction":invalid})).is_err());
}
#[test]
fn artifact_path_validation_is_lossless_and_effect_free() {
 let v=json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"retrieve","input":{"artifact_id":"00000000-0000-4000-8000-000000000001","relative_path":{"base64":"/w=="},"offset":0,"max_bytes":4},"config":{"store_root":"/not-created"}});
 assert!(artifact::parse(v.clone()).is_ok());
 let mut bad=v;bad["input"]["relative_path"]=json!("../outside");assert!(artifact::parse(bad).is_err());
 assert_eq!(artifact::PathValue::from_bytes(&[255]).bytes().unwrap(),vec![255]);
}
#[test]
fn tool_shape_validation_does_not_probe_working_directory() {
 let arguments:tool_exec::Arguments=serde_json::from_value(json!({"command":"true","cwd":"/not-present","timeout_seconds":1,"max_output_bytes":1})).unwrap();
 assert!(arguments.validate().is_ok());
 let mut bad=arguments;bad.timeout_seconds=3601;assert!(bad.validate().is_err());
}
#[test]
fn context_shared_defaults_do_not_assemble_or_access_sources() {
 let source=json!({"endpoint":{"command":"chosen","args":["invoke"]},"config":{"database_path":"/not-present"}});
 let value=json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"build","input":{"scope_id":"scope","prompt":"hello","policies":[]},"config":{"state":source,"policy":source,"understanding":source,"replay_format":"openai_responses_v1","budget_bytes":4096}});
 let parsed=context::parse(value.clone()).unwrap().into_inner();assert_eq!(parsed.config.history_page_size,100);assert_eq!(parsed.input.prompt,"hello");
 let mut bad=value;bad["input"]["policies"]=json!([{"document_id":"doc","revision":0}]);assert!(context::parse(bad).is_err());
}
#[test]
fn run_owner_and_ui_share_settings_and_partial_product_shapes() {
 use mrc_wire_session::run;
 let value=json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"run","input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"prompt"}}]},"config":{"credentials":{"type":"snapshot","access_token":"synthetic-token","expires_at":9999999999u64},"settings":{"model":"fixture","instructions":"","reasoning_effort":"none","reasoning_summary":"none","reasoning_context":"current_turn","tool_choice":{"allowed":{"mode":"auto","tools":[]}}},"turn_endpoint":{"command":"/turn","args":["invoke"]},"execute_endpoint":{"command":"/execute","args":["invoke"]}}});
 let mut valid=value.clone();valid["config"]["settings"].as_object_mut().unwrap().remove("tool_choice");assert!(run::parse(valid.clone()).is_ok());
 for effort in ["none","minimal","low","medium","high","xhigh","max","ultra"] {
  valid["config"]["settings"]["reasoning_effort"]=json!(effort);assert!(run::parse(valid.clone()).is_ok(),"{effort}");
 }
 // Invalid settings fail at either boundary, not after starting dependencies.
 assert!(run::parse(value).is_err());
 let partial:run::ResponseResult=serde_json::from_value(json!({"result_complete":false,"run_id":"0".repeat(32),"turns":1,"tool_calls_completed":0,"history_complete":false})).unwrap();
 assert!(partial.validate().is_ok());
 let omitted:mrc_wire_execute::execute::ResultProduct=serde_json::from_value(json!({"status":"limit","result_complete":false,"payloads_complete":false,"operation_status":"completed","calls_attempted":0,"calls_completed":0,"storage_selected":false,"failure":{"code":"response_limit","effects_uncertain":false}})).unwrap();
 assert!(omitted.validate().is_ok());
}
#[test]
fn shared_storage_socket_discovery_keeps_absolute_nul_free_shape() {
 let schema=serde_json::to_value(schemars::schema_for!(mrc_discovery_protocol::output::Target)).unwrap();
 assert_eq!(schema["properties"]["socket_path"]["pattern"],json!("^/[^\\u0000]*$"));
}
#[test]
fn opaque_payloads_require_presence_but_preserve_explicit_null() {
 let missing=json!({"source":"turn"});
 assert!(serde_json::from_value::<state::Evidence>(missing).is_err());
 let evidence:state::Evidence=serde_json::from_value(json!({"source":"turn","data":null})).unwrap();assert!(evidence.data.is_null());
 assert!(serde_json::from_value::<mrc_wire_provider::turn::Call>(json!({"id":"c","name":"exec"})).is_err());
 assert!(serde_json::from_value::<mrc_wire_provider::turn::Call>(json!({"id":"c","name":"exec","arguments":null})).is_ok());
}

#[test]
fn completed_run_shape_is_checked_at_both_ends() {
 let base=json!({"result_complete":true,"run_id":"0".repeat(32),"texts":["answer"],"turns":1,"tool_calls_completed":0,"evidence":{"history":[],"interaction_items":[],"supplied_history_count":0,"supplied_items_count":0,"artifacts":[],"model_responses":[],"execution_responses":[]}});
 let valid:run::ResultData=serde_json::from_value(base.clone()).unwrap();assert!(valid.validate().is_ok());
 for (field,value) in [("turns",json!(0)),("texts",json!([]))] {
  let mut invalid=base.clone();invalid[field]=value;
  let result:run::ResultData=serde_json::from_value(invalid).unwrap();assert!(result.validate().is_err());
 }
 let mut partial=base;partial["result_complete"]=json!(false);partial["turns"]=json!(0);partial["texts"]=json!([]);
 let result:run::ResultData=serde_json::from_value(partial).unwrap();assert!(result.validate().is_ok());
}

#[test]
fn retained_interaction_nullable_fields_are_required_not_omission_defaults() {
 let record=json!({"actor":{"kind":"user"},"id":"i","scope_id":"scope","ordinal":1,"input":null,"execution":null,
  "lifecycle":"pending","outcome":null,"conversation":null,"response":null,"legacy":null,
  "created_at":"now","finalized_at":null,"evidence":[]});
 assert!(state::interaction_result(json!({"interaction":record})).is_ok());
 for field in ["scope_id","ordinal","outcome","legacy","finalized_at"] {
  let mut bad=record.clone();bad.as_object_mut().unwrap().remove(field);
  assert!(state::interaction_result(json!({"interaction":bad})).is_err(),"{field}");
 }
}

#[test]
fn history_receipt_transfer_is_explicit_and_defaults_to_full_evidence() {
 for (operation,input) in [
  ("history_read",json!({"scope_id":"scope","after_ordinal":0,"limit":100})),
  ("interaction_get",json!({"interaction_id":"interaction"})),
 ] {
  let parsed=state::Request::parse(envelope(operation,input.clone())).unwrap();
  assert!(match parsed.operation {
   state::Operation::HistoryRead {include_evidence,..}|state::Operation::InteractionGet {include_evidence,..}=>include_evidence,
   _=>panic!("wrong operation"),
  });
  let mut input=input;input["include_evidence"]=json!(false);
  let parsed=state::Request::parse(envelope(operation,input.clone())).unwrap();
  assert!(!match parsed.operation {
   state::Operation::HistoryRead {include_evidence,..}|state::Operation::InteractionGet {include_evidence,..}=>include_evidence,
   _=>panic!("wrong operation"),
  });
  input["include_evidence"]=Value::Null;
  assert!(state::Request::parse(envelope(operation,input)).is_err());
 }
}

#[test]
fn run_product_preserves_evidence_and_rejects_presentation_mode() {
 use mrc_wire_session::run;
 use mrc_discovery_protocol::validation::Validate;
 let mut value=serde_json::json!({"result_complete":true,"run_id":"a".repeat(32),
  "texts":["answer"],"turns":1,"tool_calls_completed":0,"evidence":{"history":[],"interaction_items":[],
  "supplied_history_count":0,"supplied_items_count":1,"artifacts":[],"model_responses":[{"native":{"future":[null,3]}}],"execution_responses":[]}});
 let result:run::ResultData=serde_json::from_value(value.clone()).unwrap();result.validate().unwrap();
 assert_eq!(result.evidence.unwrap().model_responses,value["evidence"]["model_responses"].as_array().unwrap().clone());
 value["result_projection"]=serde_json::json!("client");assert!(serde_json::from_value::<run::ResultData>(value).is_err());
}

#[test]
fn run_completion_is_independent_of_optional_evidence() {
 use mrc_wire_session::run;
 use mrc_discovery_protocol::validation::Validate;
 let value=serde_json::json!({"result_complete":true,"run_id":"a".repeat(32),"texts":["answer"],"turns":1,"tool_calls_completed":0});
 let result:run::ResultData=serde_json::from_value(value.clone()).unwrap();
 result.validate().unwrap();assert!(result.evidence.is_none());
 assert_eq!(serde_json::to_value(result).unwrap(),value);
 let mut invalid=value.clone();invalid["evidence"]=serde_json::Value::Null;
 assert!(serde_json::from_value::<run::ResultData>(invalid).is_err());
 let mut invalid=value;invalid["history"]=serde_json::json!([]);
 assert!(serde_json::from_value::<run::ResultData>(invalid).is_err());
}
