//! Exercise the actual Host process observer and entry journal in an isolated process.
use std::{fs, io::{self, Write}, process::Command, sync::{Arc, Mutex}};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use mrc_invocation::observation::{RetentionSelection, for_request_selected};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl Write for Capture {
 fn write(&mut self, bytes:&[u8])->io::Result<usize>{self.0.lock().unwrap().extend_from_slice(bytes);Ok(bytes.len())}
 fn flush(&mut self)->io::Result<()>{Ok(())}
}

#[test]
fn host_entry_fixture(){
 let Some(directory)=std::env::var_os("MRC_TEST_RETENTION_ENTRY") else{return;};
 let directory=std::path::PathBuf::from(directory);
 let invocation=protocol::interfaces::host::Invocation{
  reporting_component:None,
  endpoint:protocol::interfaces::invocation::Endpoint{client:None,command:"/bin/sh".into(),args:vec!["-c".into(),"cat >/dev/null; cat -- \"$1\" >&2; exit 3".into(),"fixture".into(),directory.join("stderr").to_str().unwrap().into()],ssh:None,discovery:None},
  retention:Default::default(),cwd:None,payload:json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000"}),
 };
 let runtime=tokio::runtime::Runtime::new().unwrap();
 let result=runtime.block_on(mrc_host::process::invoke(invocation,tokio_util::sync::CancellationToken::new()));
 fs::write(directory.join("result"),serde_json::to_vec(&result).unwrap()).unwrap();
}

#[test]
fn host_journals_original_evidence_and_retention_failure_without_archive_access(){
 let directory=tempfile::tempdir().unwrap();
 let capture=Capture::default();
 let context=mrc_reporting::Reporter::with_writer("remote-caller","test",capture.clone()).context(None,None,None);
 let descriptor=protocol::error_store::Descriptor{
  observer:protocol::error_store::Emitter{component:"remote-caller".into(),instance_id:mrc_reporting::fresh_id()},
  boundary_kind:protocol::error_store::BoundaryKind::MrcProcess,
  expected:protocol::error_store::Expected{component:None,trace_id:None,request_id:None,operation:None,executable:None},source_exclusions:vec![],
 };
 let mut observer=mrc_invocation::observation::Observation::begin(descriptor,
  RetentionSelection::socket(directory.path().join("missing.sock")).unwrap(),context);
 let original:Vec<u8>=(0..100_000).map(|n|(n%256)as u8).collect();
 for chunk in original.chunks(8192){observer.stderr_bytes(chunk);}
 observer.finish(true,json!({"exit_code":7}));
 let relayed=capture.0.lock().unwrap().clone();
 fs::write(directory.path().join("stderr"),&relayed).unwrap();
 let output=Command::new(std::env::current_exe().unwrap())
  .args(["--exact","host_entry_fixture","--nocapture"])
  .env("MRC_TEST_RETENTION_ENTRY",directory.path()).env("XDG_STATE_HOME",directory.path().join("state"))
  .env_remove("MRC_ERROR_SOCKET").env_remove("MRC_ERROR_UPSTREAM").output().unwrap();
 assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let result:Value=serde_json::from_slice(&fs::read(directory.path().join("result")).unwrap()).unwrap();
 assert_eq!(result["code"],"dependency_error");assert_eq!(result["uncertain"],true);
 let paths:Vec<_>=fs::read_dir(directory.path().join("state/mrc/emergency")).unwrap().map(|p|p.unwrap().path()).collect();
 assert_eq!(paths.len(),1);
 let text=fs::read_to_string(&paths[0]).unwrap();
 let records:Vec<Value>=text.lines().map(|line|serde_json::from_str(line).unwrap()).collect();
 assert!(records.iter().all(|record|record["component"]=="mrcd"));
 assert_eq!(records[0]["code"],"error_path_failed");
 assert_eq!(records[0]["facts"]["upstream_failure"],true);
 assert_eq!(records[0]["facts"]["process"]["exit_code"],3);
 let mut retained=Vec::new();
 for record in records.iter().filter(|record|record["code"]=="error_evidence_chunk"){
  assert_eq!(record["facts"]["offset"],retained.len()as u64);
  retained.extend(STANDARD.decode(record["facts"]["data_base64"].as_str().unwrap()).unwrap());
 }
 assert_eq!(retained,relayed);
 let mut recovered=Vec::new();let mut failure_seen=false;
 for line in retained.split(|byte|*byte==b'\n').filter(|line|!line.is_empty()){
  match protocol::codec::decode::<protocol::report::Frame>(line,protocol::report::FRAME_BYTES).unwrap(){
   protocol::report::Frame::Report(report)=>{failure_seen=true;assert_eq!(report.code,protocol::report::RETENTION_FAILURE);assert_eq!(report.facts["process"]["exit_code"],7);},
   protocol::report::Frame::Evidence(chunk)=>recovered.extend(STANDARD.decode(chunk.data_base64).unwrap()),
   protocol::report::Frame::End(end)=>assert!(end.source_complete),
  }
 }
 assert!(failure_seen);assert_eq!(recovered,original);
 assert_eq!(records.last().unwrap()["facts"]["complete"],true);
}

#[test]
fn disabled_entry_receiver_does_not_receive_ordinary_errors(){
 let mut observer=for_request_selected("mrcd","test",protocol::error_store::Expected{
  component:None,trace_id:None,request_id:None,operation:None,executable:None,
 },false,RetentionSelection::disabled());
 observer.on_retention_failure(|_,_|panic!("disabled capture is not an emergency"));
 observer.stderr_bytes(b"ordinary error\n");
 assert_eq!(observer.finish(true,json!({"exit_code":1})).retention_state,protocol::observation::RetentionState::Disabled);
}

// Each role is an actual process; the SSH launcher executes the generated
// remote command locally, isolating selection/forwarding from SSH credentials.
#[test]
fn composed_entry_fixture(){
 use std::io::Read;
 let Some(role)=std::env::var_os("MRC_TEST_COMPOSED_ROLE") else{return;};
 let directory=std::path::PathBuf::from(std::env::var_os("MRC_TEST_COMPOSED_DIR").unwrap());
 if role=="remote" {
  assert!(std::env::var_os("MRC_ERROR_SOCKET").is_none());
  assert_eq!(std::env::var("MRC_ERROR_UPSTREAM").unwrap(),"1");
  let mut request=String::new();io::stdin().read_to_string(&mut request).unwrap();
  let mut observer=mrc_invocation::observation::for_request("remote-observer","test",protocol::error_store::Expected{
   component:None,trace_id:None,request_id:None,operation:None,executable:None,
  },false).unwrap();
  observer.stderr_bytes(b"original remote failure\0\xff\n");
  observer.finish(true,json!({"exit_code":7}));return;
 }
 let socket=directory.join("error.sock");
 mrc_invocation::archive::ping(&socket).unwrap();
 // The test service has stopped before its pong is returned.
 assert!(!socket.exists());
 let invocation:protocol::interfaces::host::Invocation=serde_json::from_slice(&fs::read(directory.join("invocation")).unwrap()).unwrap();
 let runtime=tokio::runtime::Runtime::new().unwrap();
 let result=runtime.block_on(mrc_host::process::invoke(invocation,tokio_util::sync::CancellationToken::new()));
 fs::write(directory.join("result"),serde_json::to_vec(&result).unwrap()).unwrap();
}
#[test]
fn verified_archive_loss_after_ssh_invocation_preserves_remote_evidence_at_entry(){
 use std::{io::{BufRead,BufReader},os::unix::{fs::PermissionsExt,net::UnixListener}};
 let directory=tempfile::tempdir().unwrap();let socket=directory.path().join("error.sock");
 let listener=UnixListener::bind(&socket).unwrap();let server_socket=socket.clone();
 let server=std::thread::spawn(move||{
  let(mut stream,_)=listener.accept().unwrap();let mut request=String::new();
  BufReader::new(stream.try_clone().unwrap()).read_line(&mut request).unwrap();
  let request:Value=serde_json::from_str(&request).unwrap();assert_eq!(request["operation"],"ping");
  drop(listener);fs::remove_file(server_socket).unwrap();
  writeln!(stream,"{}",json!({"protocol":"mrc-error-store","version":1,"request_id":request["request_id"],"status":"ok","result":{"ready":true}})).unwrap();
 });
 let launcher=directory.path().join("ssh");
 fs::write(&launcher,"#!/bin/sh\nfor arg do remote=$arg; done\nexport MRC_TEST_COMPOSED_ROLE=remote\nexec /bin/sh -c \"$remote\"\n").unwrap();
 fs::set_permissions(&launcher,fs::Permissions::from_mode(0o700)).unwrap();
 let invocation=protocol::interfaces::host::Invocation{
  reporting_component:None,
  endpoint:protocol::interfaces::invocation::Endpoint{client:None,command:std::env::current_exe().unwrap(),args:vec!["--exact".into(),"composed_entry_fixture".into(),"--nocapture".into()],
   ssh:Some(protocol::interfaces::ssh::Connection{ssh_binary:launcher,config_file:"/dev/null".into(),destination:"host-y".into()}),discovery:None},
  retention:Default::default(),cwd:None,payload:json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000"}),
 };
 fs::write(directory.path().join("invocation"),serde_json::to_vec(&invocation).unwrap()).unwrap();
 let output=Command::new(std::env::current_exe().unwrap()).args(["--exact","composed_entry_fixture","--nocapture"])
  .env("MRC_TEST_COMPOSED_ROLE","entry").env("MRC_TEST_COMPOSED_DIR",directory.path())
  .env("MRC_ERROR_SOCKET",&socket).env_remove("MRC_ERROR_UPSTREAM")
  .env("XDG_STATE_HOME",directory.path().join("state")).output().unwrap();
 server.join().unwrap();assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
 let result:Value=serde_json::from_slice(&fs::read(directory.path().join("result")).unwrap()).unwrap();
 assert_eq!(result["code"],"dependency_error");assert_eq!(result["uncertain"],true);
 let paths:Vec<_>=fs::read_dir(directory.path().join("state/mrc/emergency")).unwrap().map(|p|p.unwrap().path()).collect();
 assert_eq!(paths.len(),1);
 let text=fs::read_to_string(&paths[0]).unwrap();let entries:Vec<Value>=text.lines().map(|l|serde_json::from_str(l).unwrap()).collect();
 assert!(entries.iter().all(|r|r["component"]=="mrcd"));
 assert_eq!(entries[0]["code"],"error_path_failed");
 let mut forwarded=Vec::new();
 for record in entries.iter().filter(|r|r["code"]=="error_evidence_chunk"){
  forwarded.extend(STANDARD.decode(record["facts"]["data_base64"].as_str().unwrap()).unwrap());
 }
 let mut original=Vec::new();
 for line in forwarded.split(|b|*b==b'\n').filter(|l|!l.is_empty()){
  let frame:protocol::report::Frame=protocol::codec::decode(line,protocol::report::FRAME_BYTES).unwrap();
  match frame {
   protocol::report::Frame::Report(report)=>assert_eq!(report.code,protocol::report::UPSTREAM_EVIDENCE),
   protocol::report::Frame::Evidence(chunk)=>original.extend(STANDARD.decode(chunk.data_base64).unwrap()),
   protocol::report::Frame::End(end)=>assert!(end.source_complete),
  }
 }
 assert_eq!(original,b"original remote failure\0\xff\n");
 assert_eq!(entries.last().unwrap()["facts"]["complete"],true);
}
