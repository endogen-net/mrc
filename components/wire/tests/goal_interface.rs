use mrc_discovery_protocol::interfaces::{goal,state};
use serde_json::{Value,json};
fn request()->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"goal_create","input":{"definition":{"name":"work","instructions":"instructions","scope_id":"scope","runtime_ref":"frontend","locations":[]}},"config":{"database_path":"/goals.sqlite"}})}
#[test]
fn goal_admission_and_discovery_agree_and_state_has_no_active_goal_api(){
 let schema=goal::request_schema();let validator=jsonschema::validator_for(&schema).unwrap();assert!(validator.is_valid(&request()));assert!(goal::Request::parse(request()).is_ok());assert!(state::Request::parse(request()).is_err());
 for change in ["path","runtime","trace","extra","missing","null"]{
  let mut v=request();match change{"path"=>v["config"]["database_path"]=json!("relative"),"runtime"=>v["input"]["definition"]["runtime_ref"]=json!("../escape"),"trace"=>v["trace_id"]=json!("invalid"),"extra"=>v["input"]["definition"]["surprise"]=json!(true),"missing"=>{v["input"]["definition"].as_object_mut().unwrap().remove("scope_id");},"null"=>v["error_socket"]=Value::Null,_=>unreachable!()}
  assert!(goal::Request::parse(v).is_err(),"{change}");
 }
 let response=goal::response_schema();for op in ["database_init","goal_create","goal_update","goal_get","goal_list","goal_import"]{assert!(schema.to_string().contains(op));assert!(response["x-mrc-operation-results"].get(op).is_some());}
}
#[test]
fn products_require_complete_definition_and_import_count(){
 let op=goal::Operation::GoalGet{goal:goal::Selector::Name{name:"work".into()}};
 let mut g=request()["input"]["definition"].clone();g["id"]=json!("id");g["revision"]=json!(1);let mut result=json!({"goal":g});assert!(goal::validate_result(&op,&result).is_ok());result["goal"]["revision"]=json!(-1);assert!(goal::validate_result(&op,&result).is_err());
 let goal:goal::Goal=serde_json::from_value(g).unwrap();let op=goal::Operation::GoalImport{goals:vec![goal]};assert!(goal::validate_result(&op,&json!({"imported":1})).is_ok());assert!(goal::validate_result(&op,&json!({"imported":0})).is_err());
}

#[test]
fn goal_instructions_are_canonical_free_form_and_may_be_empty(){
 let validator=jsonschema::validator_for(&goal::request_schema()).unwrap();
 for text in ["", "## Work\n\nPlace docs in docs/.\nDestination: host:/srv/λ"] {
  let mut value=request();value["input"]["definition"]["instructions"]=json!(text);
  assert!(validator.is_valid(&value));assert!(goal::Request::parse(value).is_ok());
 }
 for keep_new in [false,true] {
  let mut value=request();value["input"]["definition"]["purpose"]=json!("old spelling");
  if !keep_new{value["input"]["definition"].as_object_mut().unwrap().remove("instructions");}
  assert!(!validator.is_valid(&value));assert!(goal::Request::parse(value).is_err());
 }
}

#[test]
fn conditional_goal_update_revision_matches_admission_and_schema(){
 let mut value=request();value["operation"]=json!("goal_update");
 value["input"]["goal"]=json!({"id":"goal"});value["input"]["expected_revision"]=json!(3);
 let validator=jsonschema::validator_for(&goal::request_schema()).unwrap();
 assert!(validator.is_valid(&value));assert!(goal::Request::parse(value.clone()).is_ok());
 value["input"]["expected_revision"]=json!(-1);
 assert!(!validator.is_valid(&value));assert!(goal::Request::parse(value).is_err());
}
