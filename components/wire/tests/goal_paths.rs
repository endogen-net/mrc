use mrc_wire_session::goal;
use mrc_wire_management::tool_goal;
use serde_json::{Value,json};
fn request(op:&str,input:Value)->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":op,"input":input,"config":{"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"goal":{"database_path":"/goals.db","current_goal":{"id":"bound"}}}})}
#[test]
fn path_tool_schemas_and_parsers_share_the_public_shapes(){
 let schema=jsonschema::validator_for(&tool_goal::request_schema()).unwrap();
 for (op,input) in [
  ("goal_path_list",json!({})),("goal_path_get",json!({"path_id":"one"})),
  ("goal_path_add",json!({"definition":{"path":"/srv/project","working_directory":true}})),
  ("goal_path_update",json!({"goal":{"name":"explicit"},"path_id":"one","definition":{"path":"ssh://user@host:2222/srv/project","description":"Live server directory","working_directory":false}})),
  ("goal_path_remove",json!({"path_id":"one"})),
 ]{
  let raw=request(op,input);assert!(schema.is_valid(&raw),"{raw}");assert!(tool_goal::Request::parse(raw.clone()).is_ok());
  let mut bad=raw;bad["input"]["database_path"]=json!("/other");assert!(!schema.is_valid(&bad));assert!(tool_goal::Request::parse(bad).is_err());
 }
 let operations=goal::request_schema();let schema=jsonschema::validator_for(&operations).unwrap();
 let raw=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"goal_path_add","input":{"goal":{"id":"bound"},"definition":{"path":"/project","working_directory":true}},"config":{"database_path":"/goals.db"}});
 assert!(schema.is_valid(&raw));assert!(goal::Request::parse(raw).is_ok());
}
#[test]
fn path_results_remain_typed_and_enforce_index_invariants(){
 let op=goal::Operation::GoalPathList{goal:goal::Selector::Id{id:"bound".into()}};
 let valid=json!({"goal_id":"bound","entries":[{"id":"one","path":"/project","working_directory":true},{"id":"two","path":"user@host:/srv/project","working_directory":false,"description":"Remote directory"}]});
 assert!(goal::validate_result(&op,&valid).is_ok());
 let results=goal::response_schema();
 let validator=jsonschema::validator_for(&results["x-mrc-operation-results"]["goal_path_list"]).unwrap();
 assert!(validator.is_valid(&valid),"{}",validator.iter_errors(&valid).map(|e|e.to_string()).collect::<Vec<_>>().join("; "));
 for field in ["id","path","working_directory"]{
  let mut bad=valid.clone();bad["entries"][1][field]=bad["entries"][0][field].clone();assert!(goal::validate_result(&op,&bad).is_err());
 }
 let mut bad=valid.clone();bad["entries"][0]["unexpected"]=json!(true);assert!(goal::validate_result(&op,&bad).is_err());
 let get=goal::Operation::GoalPathGet{goal:goal::Selector::Id{id:"bound".into()},path_id:"one".into()};
 assert!(goal::validate_result(&get,&json!({"goal_id":"bound","entry":{"id":"two","path":"/project","working_directory":true}})).is_err());
 assert!(goal::Operation::GoalPathAdd{goal:goal::Selector::Id{id:"bound".into()},definition:goal::PathDefinition{path:"relative".into(),description:None,working_directory:false}}.validate().is_err());
}

#[test]
fn definition_tool_schemas_require_guard_and_reuse_goal_definition(){
 let schema=jsonschema::validator_for(&tool_goal::request_schema()).unwrap();
 let definition=json!({"name":"/projects/test","instructions":"test","locations":[],"scope_id":"s","runtime_ref":"default-custom"});
 for op in ["goal_create","goal_update"] {
  let mut raw=request(op,json!({"definition":definition}));
  if op=="goal_update" {
   assert!(!schema.is_valid(&raw));assert!(tool_goal::Request::parse(raw.clone()).is_err());
   raw["input"]["expected_revision"]=json!(0);
  }
  assert!(schema.is_valid(&raw));assert!(tool_goal::Request::parse(raw.clone()).is_ok());
  let mut bad=raw.clone();bad["input"]["definition"]["database_path"]=json!("/injected");
  assert!(!schema.is_valid(&bad));assert!(tool_goal::Request::parse(bad).is_err());
  if op=="goal_update" {
   for value in [json!(null),json!(-1)] {
    let mut bad=raw.clone();bad["input"]["expected_revision"]=value;
    assert!(!schema.is_valid(&bad));assert!(tool_goal::Request::parse(bad).is_err());
   }
  }
  assert!(tool_goal::response_schema()["x-mrc-operation-results"][op].is_object());
 }
}

#[test]
fn single_command_tool_schemas_and_receipts_match_the_saved_goal() {
 let schema=jsonschema::validator_for(&tool_goal::request_schema()).unwrap();
 let command=json!({"name":"archive","purpose":"Package sources","command":"make dist","key":"f7"});
 let base=json!({"id":"bound","name":"/g","scope_id":"s","runtime_ref":"r","locations":[],"instructions":"","revision":4});
 for (op,input) in [
  ("goal_command_set",json!({"command":command,"expected_revision":3})),
  ("goal_command_remove",json!({"name":"archive","expected_revision":3})),
 ] {
  let raw=request(op,input);
  assert!(schema.is_valid(&raw));
  let parsed=tool_goal::Request::parse(raw.clone()).unwrap();
  let tool_goal::Operation::Goal(operation,_)=parsed.operation else {panic!("expected Goal operation")};
  let mut result=json!({"goal":base});
  let set=op=="goal_command_set";
  if set {result["goal"]["commands"]=json!([command]);}
  assert!(goal::validate_result(&operation,&result).is_ok());
  let mut wrong=result.clone();
  wrong["goal"]["id"]=json!("another-goal");
  assert!(goal::validate_result(&operation,&wrong).is_err());
  wrong=result.clone();
  wrong["goal"]["revision"]=json!(3);
  assert!(goal::validate_result(&operation,&wrong).is_err());
  result["goal"]["commands"]=if set {json!([])} else {json!([command])};
  assert!(goal::validate_result(&operation,&result).is_err());
  let mut missing=raw;
  missing["input"].as_object_mut().unwrap().remove("expected_revision");
  assert!(!schema.is_valid(&missing));
  assert!(tool_goal::Request::parse(missing).is_err());
 }
}
