use mrc_wire_error::tool_error as tool;
use mrc_discovery_protocol::error_store as store;
use serde_json::{Value,json};
const ID:&str="12345678-1234-4234-8234-123456789abc";
fn request(op:&str,input:Value)->Value{json!({"protocol":"mrc-component","version":1,"trace_id":ID,"operation":op,"input":input,"config":{"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"error":{"socket_path":"/error.sock"}}})}
#[test]
fn query_tools_reuse_owner_input_types_and_generated_schemas(){
 let definitions=tool::Operation::schema_definitions();assert_eq!(definitions.len(),6);
 for (name,input,config,_) in definitions{
  let expected=match name{
   "describe_tools"=>mrc_discovery_protocol::schemas::generated::<tool::Empty>(),
   "error_list"=>mrc_discovery_protocol::schemas::generated::<store::List>(),
   "error_get"=>mrc_discovery_protocol::schemas::generated::<store::Get>(),
   "error_get_observation"=>mrc_discovery_protocol::schemas::generated::<store::GetObservation>(),
   "error_read_raw"=>mrc_discovery_protocol::schemas::generated::<store::ReadRaw>(),
   "error_read_evidence"=>mrc_discovery_protocol::schemas::generated::<store::ReadEvidence>(),
   _=>panic!("unexpected tool"),
  };assert_eq!(input,expected);assert!(config.is_object());
 }
 assert_eq!(tool::request_schema()["oneOf"].as_array().unwrap().len(),6);
 assert!(tool::response_schema().is_object());
}
#[test]
fn all_read_operations_parse_but_ingestion_and_endpoint_injection_do_not(){
 for (op,input) in [
  ("error_list",json!({"trace_id":ID,"limit":100})),
  ("error_get",json!({"report_id":ID})),
  ("error_get_observation",json!({"observation_id":ID})),
  ("error_read_raw",json!({"observation_id":ID,"offset":0,"length":store::READ_BYTES})),
  ("error_read_evidence",json!({"report_id":ID,"attachment":"body","offset":0,"length":1})),
 ]{assert!(matches!(tool::Request::parse(request(op,input)).unwrap().operation,tool::Operation::Error(..)));}
 for op in ["append","error_append","error_settle","ping","export"]{assert!(tool::Request::parse(request(op,json!({}))).is_err());}
 assert!(tool::Request::parse(request("error_list",json!({"socket_path":"/other.sock"}))).is_err());
 let mut r=request("error_list",json!({}));r["config"]["error"]["timeout_seconds"]=json!(0);assert!(tool::Request::parse(r).is_err());
}

fn operation(name:&str,input:Value)->store::Operation{store::Request::new(ID.into(),name,input).unwrap().operation}
fn descriptor()->Value{json!({"observer":{"component":"fixture","instance_id":ID},"boundary_kind":"mrc_process","expected":{}})}
fn header()->Value{json!({"protocol":"mrc-message","version":2,"record":"report","report_id":ID,"instance_id":ID,"component":"fixture","component_version":"1","timestamp_ms":0,"level":"error","disposition":"observation","code":"fixture_failed","message":"Original 日本語","facts_version":1,"facts":{"original":true},"attachments":[{"name":"body","source":"fixture","media_type":"application/octet-stream","representation":"observed_bytes"}]})}
fn report_result()->Value{json!({"header":header(),"sequence":1,"observation_id":ID,"attachments":[{"name":"body","bytes_received":3,"valid":true,"report_complete":false,"end":null}],"storage":{"durable_through":100,"settlement":null}})}
fn summary()->Value{json!({"sequence":5,"report_id":ID,"observation_id":ID,"level":"error","code":"fixture_failed","timestamp_ms":0,"identity_conflict":false})}
#[test]
fn query_discovery_results_derive_from_public_types(){
 let schemas=store::query_result_schemas();let tool=tool::response_schema();
 assert_eq!(schemas.as_object().unwrap().len(),5);
 for (name,schema) in schemas.as_object().unwrap(){assert_eq!(&tool["x-mrc-operation-results"][format!("error_{name}")],schema);}
 assert_eq!(schemas["get"],mrc_discovery_protocol::schemas::generated::<store::GetResult>());
 assert_eq!(schemas["get_observation"],mrc_discovery_protocol::schemas::generated::<store::ObservationResult>());
 let required=schemas["get"]["properties"]["storage"]["required"].as_array().unwrap();assert!(required.contains(&json!("settlement")));
 assert!(store::query_response_schema()["properties"]["result"].is_object());
}
#[test]
fn report_results_validate_full_structure_without_reinterpreting_failure(){
 let op=operation("get",json!({"report_id":ID}));let good=report_result();
 let decoded=store::QueryResult::parse_for(&op,good.clone()).unwrap();assert_eq!(serde_json::to_value(decoded).unwrap(),good);
 for pointer in ["/header/facts_version","/storage/durable_through","/sequence"]{
  let mut bad=good.clone();*bad.pointer_mut(pointer).unwrap()=json!("invalid");assert!(store::QueryResult::parse_for(&op,bad).is_err());
 }
 let mut bad=good.clone();bad["header"]["facts_version"]=json!(0);assert!(store::QueryResult::parse_for(&op,bad).is_err());
 let mut bad=good.clone();bad["attachments"][0]["report_complete"]=json!(true);assert!(store::QueryResult::parse_for(&op,bad).is_err());
 let mut bad=good.clone();bad["attachments"][0]["name"]=json!("other");assert!(store::QueryResult::parse_for(&op,bad).is_err());
 let mut bad=good.clone();bad["attachments"].as_array_mut().unwrap().push(good["attachments"][0].clone());assert!(store::QueryResult::parse_for(&op,bad).is_err());
 let mut bad=good.clone();bad["storage"].as_object_mut().unwrap().remove("settlement");assert!(store::QueryResult::parse_for(&op,bad).is_err());
 let mut bad=good.clone();bad["unexpected"]=json!(true);assert!(store::QueryResult::parse_for(&op,bad).is_err());
 // All emitted frames may be retained even when the original source was limited.
 let mut ended=good;ended["attachments"][0]["report_complete"]=json!(true);
 ended["attachments"][0]["end"]=json!({"protocol":"mrc-message","version":2,"record":"evidence_end","report_id":ID,"name":"body","bytes_emitted":3,"sha256":"0".repeat(64),"source_complete":false,"ended_by":"source_limit"});
 assert!(store::QueryResult::parse_for(&op,ended.clone()).is_ok());
 // Invalid end frames are evidence too, provided their original structure is valid.
 ended["attachments"][0]["valid"]=json!(false);ended["attachments"][0]["report_complete"]=json!(false);ended["attachments"][0]["end"]["bytes_emitted"]=json!(4);
 assert!(store::QueryResult::parse_for(&op,ended.clone()).is_ok());
 ended["attachments"][0]["end"]["sha256"]=json!("bad");assert!(store::QueryResult::parse_for(&op,ended).is_err());
}
#[test]
fn observation_retains_open_observer_facts_and_checks_retention_and_defects(){
 let op=operation("get_observation",json!({"observation_id":ID,"after":4}));
 let good=json!({"observation_id":ID,"descriptor":descriptor(),"durable_through":100,"settlement":{"observation_id":ID,"observed_bytes":105,"eof":false,"process":{"native_fact":["original",7]},"retention_gap":{"acknowledgement":"unknown"}},"defects":[{"sequence":5,"offset":90,"code":"invalid_frame"}],"next_after":5});
 assert_eq!(serde_json::to_value(store::QueryResult::parse_for(&op,good.clone()).unwrap()).unwrap(),good);
 for (pointer,value) in [("/descriptor/observer/instance_id",json!("wrong")),("/settlement/observed_bytes",json!(99)),("/settlement/process",json!([])),("/defects/0/sequence",json!(4)),("/next_after",json!(6)),("/defects/0/offset",json!(101))]{
  let mut bad=good.clone();*bad.pointer_mut(pointer).unwrap()=value;assert!(store::QueryResult::parse_for(&op,bad).is_err(),"{pointer}");
 }
 let mut bad=good.clone();bad["settlement"]["observation_id"]=json!("22345678-1234-4234-8234-123456789abc");assert!(store::QueryResult::parse_for(&op,bad).is_err());
 let mut pending=good;pending["settlement"]=Value::Null;assert!(store::QueryResult::parse_for(&op,pending).is_ok());
}
#[test]
fn list_results_check_bounds_order_available_filters_and_cursor(){
 let op=operation("list",json!({"after":4,"limit":1,"level":"error","code":"fixture_failed","since_ms":0}));
 let good=json!({"reports":[summary()],"next_after":5});assert!(store::QueryResult::parse_for(&op,good.clone()).is_ok());
 for (pointer,value) in [("/reports/0/level",json!("warning")),("/reports/0/code",json!("different")),("/reports/0/timestamp_ms",json!(-1)),("/reports/0/sequence",json!(4)),("/reports/0/identity_conflict",json!(null)),("/next_after",json!(6))]{let mut bad=good.clone();*bad.pointer_mut(pointer).unwrap()=value;assert!(store::QueryResult::parse_for(&op,bad).is_err(),"{pointer}");}
 assert!(store::QueryResult::parse_for(&op,json!({"reports":[],"next_after":4})).is_ok());
 assert!(store::QueryResult::parse_for(&op,json!({"reports":[summary(),summary()],"next_after":5})).is_err());
}
#[test]
fn byte_results_check_full_shape_identity_exact_range_and_operation(){
 let op=operation("read_raw",json!({"observation_id":ID,"offset":3,"length":3}));
 let good=json!({"observation_id":ID,"offset":3,"data_base64":"AP9h","next_offset":6});
 assert!(store::QueryResult::parse_for(&op,good.clone()).is_ok());
 for (key,value) in [("observation_id",json!("wrong")),("offset",json!(0)),("next_offset",json!(7)),("data_base64",json!("invalid")),("data_base64",json!("YWFhYQ=="))]{let mut bad=good.clone();bad[key]=value;assert!(store::QueryResult::parse_for(&op,bad).is_err());}
 let op=operation("read_evidence",json!({"report_id":ID,"attachment":"body","offset":3,"length":3}));
 assert!(store::QueryResult::parse_for(&op,good).is_err());
 let good=json!({"report_id":ID,"attachment":"body","offset":3,"data_base64":"","next_offset":3});assert!(store::QueryResult::parse_for(&op,good.clone()).is_ok());
 let mut bad=good;bad["attachment"]=json!("other");assert!(store::QueryResult::parse_for(&op,bad).is_err());
 assert!(store::QueryResult::parse_for(&operation("ping",json!({})),json!({"ready":true})).is_err());
}
