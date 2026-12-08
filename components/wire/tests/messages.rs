use mrc_discovery_protocol::{codec, component::*, message::*, report::{self,Report}, schemas};
use serde_json::{Value,json};
fn error()->Value {json!({"protocol":"mrc-message","version":2,"record":"report","report_id":"00000000-0000-4000-8000-000000000001","instance_id":"00000000-0000-4000-8000-000000000002","component":"mrc-test","component_version":"1","trace_id":"550e8400-e29b-41d4-a716-446655440000","timestamp_ms":123,"level":"error","disposition":"terminal","code":"evidence_capture_failed","message":"Required receipt failed","outcome":"failed","settlement":"uncertain","request_id":"call-1","facts_version":1,"facts":{"bytes_received":7,"complete":false}})}
fn decode(value:&Value)->Result<Report,mrc_discovery_protocol::validation::Invalid>{codec::decode(&serde_json::to_vec(value).unwrap(),report::FRAME_BYTES-1)}
#[test]
fn errors_preserve_correlation_native_facts_and_owned_uncertainty(){
 let value=error();assert_eq!(serde_json::to_value(decode(&value).unwrap()).unwrap(),value);
 for field in ["outcome","code","message","component","component_version","version","protocol","report_id","instance_id","facts","facts_version","disposition"] {
  let mut v=value.clone();v.as_object_mut().unwrap().remove(field);assert!(decode(&v).is_err(),"{field}");
 }
 for (field,v) in [("outcome",json!("completed")),("settlement",json!("settled")),("level",json!("info")),("extra",json!(true)),("protocol",json!("observation")),("version",json!(1))] {
  let mut record=value.clone();record[field]=v;assert!(decode(&record).is_err(),"{field}");
 }
}
#[test]
fn warning_type_cannot_carry_terminal_outcome_or_settlement(){
 let mut value=error();value["level"]=json!("warning");value["disposition"]=json!("observation");value.as_object_mut().unwrap().remove("outcome");value.as_object_mut().unwrap().remove("settlement");assert!(decode(&value).is_ok());
 for (field,v) in [("outcome",json!("failed")),("settlement",json!("uncertain")),("disposition",json!("terminal"))] {let mut record=value.clone();record[field]=v;assert!(decode(&record).is_err());}
}
#[test]
fn owner_facts_are_additive_and_envelope_is_closed(){
 let mut value=error();value["facts"]["native"]=json!({"code":14,"extended_code":14,"message":"unable to open database file"});value["facts"]["future_owner_field"]=json!([1,2]);
 assert_eq!(serde_json::to_value(decode(&value).unwrap()).unwrap(),value);
 for field in ["details","source","future_envelope_field"] {let mut record=value.clone();record[field]=json!({});assert!(decode(&record).is_err());}
 // Credential exclusion is the owner's responsibility; the collector does not rewrite facts.
}
#[test]
fn product_has_no_stdout_failure_envelope_and_sockets_are_independent(){
 let p=json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"request_id":"call-1","result":{"complete":false}});
 assert!(serde_json::from_value::<Product<Value>>(p.clone()).is_ok());
 for (field,value) in [("status",json!("completed")),("error",json!({})),("warnings",json!([])),("settlement",json!("uncertain"))] {let mut invalid=p.clone();invalid[field]=value;assert!(serde_json::from_value::<Product<Value>>(invalid).is_err());}
 assert_eq!([EXIT_SUCCESS,EXIT_PRODUCTION_FAILURE,EXIT_INPUT_REJECTION,EXIT_DELIVERY_FAILURE],[0,1,2,3]);
}
#[test]
fn discovery_declares_streaming_frames_without_report_count_or_aggregate_cap(){
 let execution=serde_json::to_value(mrc_discovery_protocol::execution::ReportStream::new()).unwrap();
 assert_eq!(execution["streaming"],true);assert_eq!(execution["max_frame_bytes"],65536);assert_eq!(execution["max_evidence_chunk_bytes"],32768);
 for obsolete in ["max_records","max_total_bytes","max_record_bytes"] {assert!(execution.get(obsolete).is_none());}
 let validator=jsonschema::validator_for(&serde_json::from_str::<Value>(schemas::MESSAGE).unwrap()).unwrap();assert!(validator.is_valid(&error()));
}
#[test]
fn explicit_null_optionals_are_not_omission(){
 for field in ["trace_id","request_id","operation","causes","related","dependencies","settlement","attachments","build_id"] {let mut value=error();value[field]=Value::Null;assert!(decode(&value).is_err(),"{field}");}
 let mut value=error();value.as_object_mut().unwrap().remove("trace_id");value.as_object_mut().unwrap().remove("request_id");assert!(decode(&value).is_ok());
}
#[test]
fn independently_selected_targets_roundtrip(){
 let value=json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"test","input":{},"config":{},"output_targets":[{"id":"a","socket_path":"/one.sock","select":{"kinds":["error"],"components":[]}},{"id":"b","socket_path":"/two.sock","select":{"kinds":["error","diagnostic"],"components":["mrc-turn"]}}]});
 let request:Request<Value,Value>=serde_json::from_value(value.clone()).unwrap();assert_eq!(request.output_targets.len(),2);assert_eq!(serde_json::to_value(request).unwrap(),value);
}
#[test]
fn terminal_outcomes_must_match_exact_exit_classes(){
 use ErrorOutcome::*;
 for (exit,outcome) in [(0,None),(1,Some(Failed)),(1,Some(Cancelled)),(1,Some(Limit)),(2,Some(Rejected)),(3,Some(DeliveryFailed))] {
  assert!(outcome_matches_exit(Some(exit),outcome));for other in [None,Some(0),Some(1),Some(2),Some(3),Some(7)]{if other!=Some(exit){assert!(!outcome_matches_exit(other,outcome));}}
 }
}
#[test]
fn native_facts_keep_original_wording_and_duplicate_keys_are_rejected(){
 let mut value=error();value["facts"]=json!({"provider":{"name":"provider","code":"unsupported_value","message":"Unsupported value: 'none'.","request_id":"req-123"}});
 assert_eq!(serde_json::to_value(decode(&value).unwrap()).unwrap(),value);
 let raw=serde_json::to_string(&value).unwrap().replace("\"code\":\"unsupported_value\"","\"code\":\"first\",\"code\":\"second\"");assert!(codec::decode::<Report>(raw.as_bytes(),65535).is_err());
}
