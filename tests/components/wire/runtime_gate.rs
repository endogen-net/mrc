use mrc_wire_execute::execute;
use mrc_discovery_protocol::{interfaces::runtime_gate as g, codec, validation::Validate};
use serde_json::json;
#[test]
fn routes_and_metadata_are_explicit_and_protected(){
 let base=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"describe","input":{},
 "config":{"paths":["/tool"],"runtime":{"gate_sockets":{"queue":"/run/mrc/q.sock","understanding":"/run/mrc/u.sock"}},"tool_config":{"/tool":{"database_path":"/other-host/store"}}}});
 let parsed=execute::Request::from_value(base.clone()).unwrap();assert_eq!(parsed.runtime.gate_sockets.len(),2);
 let round=serde_json::to_value(parsed).unwrap();assert_eq!(round["config"]["runtime"],base["config"]["runtime"]);
 for invalid in [json!({"gate_sockets":{"queue":"relative"}}),json!({"gate_sockets":{"":"/s"}}),json!({"gate_sockets":{},"extra":true})]{
  let mut raw=base.clone();raw["config"]["runtime"]=invalid;assert!(execute::Request::from_value(raw).is_err());
 }
 let mut raw=base;raw["config"]["tool_config"]["/tool"]["runtime_gate"]=json!({});assert!(execute::Request::from_value(raw).is_err());
}
#[test]
fn gate_rejects_domains_on_wrong_transport_without_interpreting_them(){
 let mut value=json!({"protocol":"mrc-runtime-gate","version":3,"id":"call","target":"queue","timeout_seconds":1,"request":{
 "protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"arbitrary_operation","input":{"domain":"opaque"},"config":{"domain":"opaque"}}});
 assert!(codec::decode::<g::Request>(&serde_json::to_vec(&value).unwrap(),g::REQUEST_BYTES).is_ok());
 value["request"]["result_delivery"]=json!("targets");assert!(codec::decode::<g::Request>(&serde_json::to_vec(&value).unwrap(),g::REQUEST_BYTES).is_err());
}
#[test]
fn uncertain_reply_and_process_facts_cannot_contradict_completion(){
 let mut reply=g::Reply::failed("c".into(),"gate_exchange_lost",true);assert!(reply.validate().is_ok());
 reply.failure=None;assert!(reply.validate().is_err());
 reply.process=g::Process{started:Some(true),settled:true,exit_code:Some(0),signal:None,stdout_eof:true,stderr_eof:true};
 reply.observed_reports=Some(serde_json::from_value(json!({"observation_ref":{"observation_id":"00000000-0000-4000-8000-000000000001"},"report_refs":[],"reporting_state":"valid","retention_state":"disabled","observed_bytes":0,"acknowledged_bytes":0})).unwrap());assert!(reply.validate().is_ok());
 reply.process.signal=Some(9);assert!(reply.validate().is_err());
}

#[test]
fn generated_gate_schemas_are_valid(){
 use mrc_discovery_protocol::schemas;
 for (name,value) in [("runtime-gate-request",schemas::generated::<g::Request>()),("runtime-gate-reply",schemas::generated::<g::Reply>()),
    ("runtime-gate-config",schemas::generated::<g::Config>()),("runtime-invoke-request",schemas::generated::<g::AdapterRequest>())]{
  jsonschema::validator_for(&value).unwrap_or_else(|error| panic!("{name}: {error}"));
 }
}

#[test]
fn generated_endpoint_schema_accepts_server_owned_configuration(){
 let schema=g::schema::<g::Endpoint>();
 let validator=jsonschema::validator_for(&schema).unwrap();
 for config in [None,Some(json!({"database_path":"/server/state.sqlite"}))] {
  let endpoint=g::Endpoint{ssh:None,command:"/bin/component".into(),args:vec!["invoke".into()],cwd:None,config};
  let value=serde_json::to_value(endpoint).unwrap();
  assert!(validator.is_valid(&value));
  assert!(serde_json::from_value::<g::Endpoint>(value.clone()).is_ok());
  let mut invalid=value;invalid["unknown"]=json!(true);
  assert!(!validator.is_valid(&invalid));
  assert!(serde_json::from_value::<g::Endpoint>(invalid).is_err());
 }
}
