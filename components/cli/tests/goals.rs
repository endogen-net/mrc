//! Goal selection uses validated dependency outcomes, not wrapper error codes.
#![cfg(unix)]
mod common;
#[test]
fn owner_page_schema_accepts_a_serialized_goal() {
    let goal:protocol::interfaces::goal::Goal=serde_json::from_value(serde_json::json!({
        "id":"goal","revision":1,"name":"test","instructions":"test","locations":[],
        "scope_id":"goal-scope","runtime_ref":"test","account":"fixture",
        "resources":{"session_id":"session-goal","queue_id":"queue-goal","flow_ids":[],"cron_ids":[]}
    })).unwrap();
    let result=serde_json::json!({"entries":[goal],"next_after_id":null});
    let response=protocol::interfaces::goal::response_schema();
    let validator=jsonschema::validator_for(&response["x-mrc-operation-results"]["goal_list"]).unwrap();
    if let Err(error)=validator.validate(&result) {panic!("{} at {}",error,error.instance_path);}
}
use mrc_cli::goals::Goals;
use protocol::interfaces::invocation::Endpoint;
use std::os::unix::fs::PermissionsExt;

fn fixture(mode:&str)->(tempfile::TempDir,Goals) {
    let dir=tempfile::tempdir().unwrap();
    let command=dir.path().join("goal");
    let script=r#"#!/usr/bin/python3
import json, pathlib, sys, uuid
r=json.loads(sys.stdin.readline())
selector=r['input']['goal']
path=pathlib.Path(__file__).with_suffix('.calls')
with path.open('a') as f: f.write(json.dumps(selector)+'\n')
mode=MODE
if 'name' in selector and mode!='name':
 report={'protocol':'mrc-message','version':2,'record':'report',
  'report_id':str(uuid.uuid4()),'instance_id':str(uuid.uuid4()),
  'component':'mrc-goal','component_version':'0.1.0','timestamp_ms':0,
  'trace_id':r['trace_id'] if mode!='uncorrelated' else str(uuid.uuid4()),
  'request_id':r['request_id'],'level':'error','disposition':'terminal',
  'code':'not_found' if mode!='database' else 'unsupported_database',
  'message':'Goal lookup failed','facts_version':1,'facts':{},'outcome':'failed'}
 print(json.dumps(report),file=sys.stderr)
 sys.exit(1)
goal={'id':'selected' if mode=='name' else selector['id'],'revision':1,
 'name':selector.get('name','real name'),'instructions':'test','locations':[],
 'scope_id':'scope','runtime_ref':'test'}
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],
 'request_id':r['request_id'],'result':{'goal':goal}}))
"#.replace("MODE",&format!("{mode:?}"));
    std::fs::write(&command,common::goal_script(&script)).unwrap();
    std::fs::set_permissions(&command,std::fs::Permissions::from_mode(0o700)).unwrap();
    (dir,Goals{endpoint:Endpoint{client:None,command,args:vec![],ssh:None,discovery:None},database:String::new()})
}
fn calls(dir:&tempfile::TempDir)->Vec<serde_json::Value> {
    std::fs::read_to_string(dir.path().join("goal.calls")).unwrap().lines()
        .map(|line|serde_json::from_str(line).unwrap()).collect()
}
#[tokio::test]
async fn client_route_is_used_without_invoking_the_remote_local_execution_path() {
    let (dir,mut goals)=fixture("name");
    goals.endpoint.client=Some(protocol::interfaces::invocation::Address{
        command:goals.endpoint.command.clone(),args:goals.endpoint.args.clone(),ssh:None,discovery:None});
    goals.endpoint.command="/remote-local/not-on-this-machine".into();
    assert_eq!(goals.resolve("goal-id").await.unwrap().id,"selected");
    assert_eq!(calls(&dir).len(),1);
}
#[tokio::test]
async fn failed_explicit_client_route_never_falls_back_to_execution() {
    let (dir,mut goals)=fixture("name");
    goals.endpoint.client=Some(protocol::interfaces::invocation::Address{
        command:dir.path().join("missing-client"),args:vec![],ssh:None,discovery:None});
    assert!(goals.resolve("goal-id").await.is_err());
    assert!(!dir.path().join("goal.calls").exists());
}
#[tokio::test]
async fn valid_not_found_tries_id_without_relabeling_the_dependency_error() {
    let (dir,goals)=fixture("missing");
    let goal=goals.resolve("goal-id").await.unwrap();
    assert_eq!(goal.id,"goal-id");
    assert_eq!(calls(&dir),vec![serde_json::json!({"name":"goal-id"}),serde_json::json!({"id":"goal-id"})]);
}
#[tokio::test]
async fn exact_name_still_takes_precedence() {
    let (dir,goals)=fixture("name");
    assert_eq!(goals.resolve("goal-id").await.unwrap().id,"selected");
    assert_eq!(calls(&dir).len(),1);
}
#[tokio::test]
async fn unrelated_failure_does_not_try_id() {
    let (dir,goals)=fixture("database");
    let failure=goals.resolve("goal-id").await.err().expect("lookup must fail");
    assert_eq!(failure.code,"dependency_error");
    assert!(!failure.uncertain);
    assert!(!failure.causes.is_empty());
    assert_eq!(calls(&dir).len(),1);
}
#[tokio::test]
async fn uncorrelated_not_found_does_not_try_id() {
    let (dir,goals)=fixture("uncorrelated");
    let failure=goals.resolve("goal-id").await.err().expect("lookup must fail");
    assert!(failure.uncertain);
    assert_eq!(calls(&dir).len(),1);
}
