//! UI composition associates independent owner-allocated references, never Goal IDs.
#![cfg(unix)]
mod common;
use mrc_cli::goals::Goals;
use mrc_wire_session::goal::Goal;
use mrc_wire_host::host::{self,Command,Reply};
use protocol::interfaces::invocation::Endpoint;
use std::os::unix::fs::PermissionsExt;
use tokio::{io::{AsyncBufReadExt,AsyncWriteExt,BufReader},net::UnixListener};

fn goal()->Goal {
 serde_json::from_value(serde_json::json!({
  "id":"organizer","revision":7,"name":"test","instructions":"test","locations":[],
  "scope_id":"state-owned","runtime_ref":"test","resources":{
   "flow_ids":["11111111-1111-4111-8111-111111111111"],"cron_ids":[]
  }
 })).unwrap()
}
fn fixture(mode:&str)->(tempfile::TempDir,Goals) {
 let dir=tempfile::tempdir().unwrap();let command=dir.path().join("goal");
 let script=r#"#!/usr/bin/python3
import json,pathlib,sys,uuid
r=json.loads(sys.stdin.readline())
assert r['operation']=='goal_resources_set'
i=r['input']
assert i['goal']=={'id':'organizer'}
p=pathlib.Path(__file__).with_suffix('.calls')
with p.open('a') as f: f.write(json.dumps(i)+'\n')
if MODE=='conflict':
 print(json.dumps({'protocol':'mrc-message','version':2,'record':'report','report_id':str(uuid.uuid4()),'instance_id':str(uuid.uuid4()),'component':'mrc-goal','component_version':'0.1.0','timestamp_ms':0,'trace_id':r['trace_id'],'request_id':r['request_id'],'level':'error','disposition':'terminal','code':'conflict','message':'Revision changed','facts_version':1,'facts':{},'outcome':'failed'}),file=sys.stderr)
 sys.exit(1)
g={'id':'organizer','revision':i['expected_revision']+1,'name':'test','instructions':'test','locations':[],'scope_id':'state-owned','runtime_ref':'test','resources':i['resources']}
if MODE=='wrong': g['resources']['session_id']='wrong-session'
print(json.dumps({'protocol':'mrc-component','version':1,'trace_id':r['trace_id'],'request_id':r['request_id'],'result':{'goal':g}}))
"#.replace("MODE",&format!("{mode:?}"));
 std::fs::write(&command,common::goal_script(&script)).unwrap();std::fs::set_permissions(&command,std::fs::Permissions::from_mode(0o700)).unwrap();
 (dir,Goals{endpoint:Endpoint{client:None,command,args:vec![],ssh:None,discovery:None},database:String::new()})
}
fn calls(dir:&tempfile::TempDir)->Vec<serde_json::Value>{
 std::fs::read_to_string(dir.path().join("goal.calls")).unwrap().lines().map(|s|serde_json::from_str(s).unwrap()).collect()
}
async fn allocator(listener:UnixListener,count:usize){
 for index in 0..count {
  let (stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);let mut line=String::new();reader.read_line(&mut line).await.unwrap();
  let request:host::Request=serde_json::from_str(&line).unwrap();
  let reply=match (index,request.command){
   (0,Command::OpenSession{})=>Reply::SessionOpened{session_id:"session-owned".into()},
   (1,Command::QueueData{command:mrc_wire_host::queue::SubmissionCommand::QueueCreate{name:None}})=>Reply::QueueData{result:mrc_wire_host::queue::SubmissionResult::Created{queue_id:"queue-owned".into()}},
   _=>panic!("unexpected allocation or retry"),
  };
  let response=host::Response{protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:request.trace_id,request_id:request.request_id,report_id:None,reply};
  let mut bytes=serde_json::to_vec(&response).unwrap();bytes.push(b'\n');reader.get_mut().write_all(&bytes).await.unwrap();
 }
}
#[tokio::test]
async fn independent_resources_are_saved_in_order_preserving_other_associations(){
 let (dir,goals)=fixture("ok");let path=dir.path().join("host.sock");let listener=UnixListener::bind(&path).unwrap();
 let worker=tokio::spawn(allocator(listener,2));let original=goal();
 let linked=goals.associate(original.clone(),&path).await.unwrap();
 assert!(linked.resources.queue_id.is_none());
 let updated=goals.associate_queue(linked,&path).await.unwrap();worker.await.unwrap();
 assert_eq!(updated.revision,9);assert_eq!(updated.resources.session_id.as_deref(),Some("session-owned"));
 assert_eq!(updated.resources.queue_id.as_deref(),Some("queue-owned"));assert_eq!(updated.resources.flow_ids,original.resources.flow_ids);
 let calls=calls(&dir);assert_eq!(calls.len(),2);assert_eq!(calls[0]["expected_revision"],7);assert_eq!(calls[1]["expected_revision"],8);
 assert_eq!(calls[0]["resources"]["session_id"],"session-owned");assert!(calls[0]["resources"]["queue_id"].is_null());
 assert_eq!(calls[1]["resources"]["queue_id"],"queue-owned");
}
#[tokio::test]
async fn saved_references_do_not_allocate_or_require_host_liveness(){
 let (dir,goals)=fixture("ok");let mut original=goal();
 original.resources.session_id=Some("saved-session".into());original.resources.queue_id=Some("saved-queue".into());
 let updated=goals.associate(original.clone(),&dir.path().join("absent.sock")).await.unwrap();
 assert_eq!(updated.resources,original.resources);assert_eq!(updated.revision,original.revision);assert!(!dir.path().join("goal.calls").exists());
}
#[tokio::test]
async fn conflict_or_bad_receipt_stops_after_one_allocation_with_identity_for_recovery(){
 for mode in ["conflict","wrong"] {
  let (dir,goals)=fixture(mode);let path=dir.path().join("host.sock");let listener=UnixListener::bind(&path).unwrap();
  let worker=tokio::spawn(allocator(listener,1));
  let failure=goals.associate(goal(),&path).await.err().expect("association must fail");worker.await.unwrap();
  assert_eq!(calls(&dir).len(),1);assert_eq!(failure.facts["allocated_session_id"],"session-owned");
  if mode=="wrong"{assert!(failure.uncertain);}
 }
}
#[tokio::test]
async fn lost_allocation_receipt_is_not_retried(){
 let (dir,goals)=fixture("ok");let path=dir.path().join("host.sock");let listener=UnixListener::bind(&path).unwrap();
 let worker=tokio::spawn(async move {
  let (stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);let mut line=String::new();reader.read_line(&mut line).await.unwrap();
  let request:host::Request=serde_json::from_str(&line).unwrap();assert!(matches!(request.command,Command::OpenSession{}));
 });
 let failure=goals.associate(goal(),&path).await.err().expect("lost receipt");worker.await.unwrap();
 assert!(failure.uncertain);assert!(!dir.path().join("goal.calls").exists());
}
