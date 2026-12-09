//! Runtime-selected Error readiness. Preparation owns this boundary, not clients.
use crate::adapter::Failure;
use mrc_invocation::observation::RetentionSelection;
use std::{io, path::Path};
use tokio_util::sync::CancellationToken;

/// Exists only at the preparation entry. It is never passed to runtime children.
pub struct Boundary {
 journal:Option<mrc_emergency::Journal>,
 phase:mrc_emergency::Phase,
 trace:Option<String>,
 pub handoff:Option<bool>,
}
impl Boundary {
 pub fn new(journal:mrc_emergency::Journal)->Self{Self{journal:Some(journal),phase:mrc_emergency::Phase::Startup,trace:None,handoff:None}}
 pub fn preparing(&mut self,trace:protocol::TraceId){self.trace=Some(trace.to_string());self.phase=mrc_emergency::Phase::Preparation;}
 pub async fn establish(&mut self,socket:Option<&Path>,cancel:&CancellationToken)->Result<RetentionSelection,Failure>{
  self.phase=mrc_emergency::Phase::ErrorVerification;
  let selection=verify(socket,cancel).await?;
  // Entry preparation journaling ends here. Later retention belongs to the
  // immediate caller; this boundary is not a replacement archive or observer.
  self.journal=None;
  Ok(selection)
 }
 pub async fn handoff_selection(&mut self,caller:Option<&Path>,replacement:Option<protocol::interfaces::invocation::Replacement>,selection:&RetentionSelection,cancel:&CancellationToken)->Result<(),Failure>{
  use protocol::interfaces::invocation as api;
  let Some(remote)=self.handoff else{return Ok(());};
  let socket=caller_socket(remote,caller,selection)?;
  let trace=self.trace.as_deref().expect("admitted trace").parse().expect("trace UUID");
  let handoff=api::RetentionHandoff{protocol:api::RetentionProtocol::MrcRetention,version:2,trace_id:trace,socket,replacement};
  if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}
  crate::delivery::json(1,&serde_json::to_value(handoff).expect("handoff"))
   .map_err(|error|Failure::new("output_delivery_failed").native(&error).at("retention_handoff"))?;
  let ready=tokio::task::spawn_blocking(read_ready).await
   .map_err(|error|Failure::new("dependency_error").native(&io::Error::other(error)).at("retention_handoff"))?
   .map_err(|error|Failure::new("dependency_error").native(&error).at("retention_handoff"))?;
  if ready.trace_id!=trace{return Err(Failure::invalid("retention_handoff","trace_id","Caller acknowledgement correlation mismatch"));}
  if cancel.is_cancelled(){return Err(Failure::new("cancelled"));}Ok(())
 }

 pub fn failure(&mut self,failure:&Failure){
  let Some(journal)=&mut self.journal else{return;};
  let mut facts=failure.facts.clone();
  facts.insert("uncertain".into(),serde_json::json!(failure.uncertain));
  if let Some(details)=&failure.details{facts.insert("details".into(),details.clone());}
  if !failure.causes.is_empty(){facts.insert("causes".into(),serde_json::json!(failure.causes));}
  if !failure.dependencies.is_empty(){facts.insert("dependencies".into(),serde_json::json!(failure.dependencies));}
  journal.record_or_stderr(self.phase,&failure.code,self.trace.as_deref(),facts);
 }
}

fn caller_socket(remote:bool,caller:Option<&Path>,selection:&RetentionSelection)->Result<Option<std::path::PathBuf>,Failure>{
 if !selection.enabled(){return Ok(None);}
 if !remote{return Ok(selection.path().map(Path::to_owned));}
 caller.map(|path|Some(path.to_owned())).ok_or_else(||Failure::invalid("retention_handoff","caller_error_socket","Remote Submit requires an operator-provided caller address for the selected Error service"))
}
// One small acknowledgement, read without a detached stdin thread. The blocking
// task is always joined; poll supplies a total five-second bound.
fn read_ready()->io::Result<protocol::interfaces::invocation::RetentionReady>{
 use protocol::interfaces::invocation::RETENTION_HANDOFF_LIMIT;
 let deadline=std::time::Instant::now()+std::time::Duration::from_secs(5);
 let mut bytes=Vec::new();
 loop{
  let left=deadline.saturating_duration_since(std::time::Instant::now());
  if left.is_zero(){return Err(io::Error::new(io::ErrorKind::TimedOut,"retention acknowledgement deadline"));}
  let mut fd=libc::pollfd{fd:0,events:libc::POLLIN,revents:0};
  let result=unsafe{libc::poll(&mut fd,1,left.as_millis().min(i32::MAX as u128)as i32)};
  if result<0{let error=io::Error::last_os_error();if error.kind()==io::ErrorKind::Interrupted{continue;}return Err(error);}
  if result==0{continue;}
  let mut byte=0u8;let n=unsafe{libc::read(0,(&mut byte as *mut u8).cast(),1)};
  if n<0{return Err(io::Error::last_os_error());}
  if n==0{return Err(io::Error::new(io::ErrorKind::UnexpectedEof,"retention acknowledgement missing"));}
  bytes.push(byte);
  if bytes.len()>RETENTION_HANDOFF_LIMIT{return Err(io::Error::new(io::ErrorKind::InvalidData,"retention acknowledgement too large"));}
  if byte==b'\n'{return protocol::codec::decode(&bytes[..bytes.len()-1],RETENTION_HANDOFF_LIMIT).map_err(io::Error::other);}
 }
}

pub async fn verify(socket:Option<&Path>,cancel:&CancellationToken)->Result<RetentionSelection,Failure>{
 if cancel.is_cancelled(){return Err(Failure::new("cancelled").at("error_verification"));}
 let Some(socket)=socket else{return Ok(RetentionSelection::disabled());};
 let selection=RetentionSelection::socket(socket.to_owned()).map_err(|error|failed(socket,&error))?;
 let path=socket.to_owned();
 // The blocking transport already has connect/read/write bounds. Keep it off
 // the async preparation executor, and do not detach work on cancellation.
 let result=tokio::task::spawn_blocking(move||mrc_invocation::archive::ping(&path)).await
  .map_err(|error|failed(socket,&io::Error::other(error)))?;
 result.map_err(|error|failed(socket,&error))?;
 if cancel.is_cancelled(){return Err(Failure::new("cancelled").at("error_verification"));}
 Ok(selection)
}
fn failed(socket:&Path,error:&io::Error)->Failure{
 let mut failure=Failure::new("dependency_error").native(error).at("error_verification");
 failure.facts.insert("socket_path".into(),serde_json::json!(socket));
 failure
}

#[cfg(test)]
mod tests {
 use super::*;
 use std::{io::{BufRead,Write},os::unix::net::UnixListener};
 use serde_json::json;
 #[tokio::test]
 async fn deliberate_disable_permanently_closes_the_emergency_journal(){
  let directory=tempfile::tempdir().unwrap();
  let mut boundary=Boundary::new(mrc_emergency::Journal::at_state_home(mrc_emergency::Entry::MrcSubmit,"test",directory.path().into()));
  boundary.preparing("550e8400-e29b-41d4-a716-446655440000".parse().unwrap());
  boundary.establish(None,&CancellationToken::new()).await.unwrap();
  let exit=crate::preparation_failure(&mut boundary,&[],Failure::new("dependency_error"),None,None,1);
  assert_eq!(exit,1);
  assert!(!directory.path().join("mrc").exists());
 }
 #[tokio::test]
 async fn direct_unobserved_submit_does_not_archive_its_own_report(){
  let directory=tempfile::tempdir().unwrap();let path=directory.path().join("error.sock");
  let listener=UnixListener::bind(&path).unwrap();
  let worker=std::thread::spawn(move||{
   let(mut stream,_)=listener.accept().unwrap();let mut line=String::new();
   std::io::BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
   let request:serde_json::Value=serde_json::from_str(&line).unwrap();assert_eq!(request["operation"],"ping");
   writeln!(stream,"{}",json!({"protocol":"mrc-error-store","version":1,"request_id":request["request_id"],"status":"ok","result":{"ready":true}})).unwrap();
   listener.set_nonblocking(true).unwrap();listener
  });
  let mut boundary=Boundary::new(mrc_emergency::Journal::at_state_home(mrc_emergency::Entry::MrcSubmit,"test",directory.path().into()));
  let trace="550e8400-e29b-41d4-a716-446655440000".parse().unwrap();boundary.preparing(trace);
  let selection=boundary.establish(Some(&path),&CancellationToken::new()).await.unwrap();
  boundary.handoff_selection(None,None,&selection,&CancellationToken::new()).await.unwrap();
  let exit=crate::preparation_failure(&mut boundary,&[],Failure::new("dependency_error").at("after_verification"),Some(trace),Some("preparation-test".into()),1);
  let listener=worker.join().unwrap();assert_eq!(exit,1);
  assert_eq!(listener.accept().unwrap_err().kind(),io::ErrorKind::WouldBlock);
  assert!(!directory.path().join("mrc/emergency").exists());
 }
 #[test]
 fn remote_selection_requires_explicit_caller_address_without_guessing(){
  let selection=RetentionSelection::socket("/remote/error.sock".into()).unwrap();
  assert!(caller_socket(true,None,&selection).is_err());
  assert_eq!(caller_socket(true,Some(Path::new("/caller/export.sock")),&selection).unwrap(),Some("/caller/export.sock".into()));
  assert_eq!(caller_socket(false,Some(Path::new("/ignored.sock")),&selection).unwrap(),Some("/remote/error.sock".into()));
  assert_eq!(caller_socket(true,None,&RetentionSelection::disabled()).unwrap(),None);
 }
 #[test]
 fn caller_mapping_is_optional_strict_and_cannot_enable_a_disabled_archive(){
  use protocol::validation::Validate;
  let base:serde_json::Value=serde_json::from_str(include_str!("../../../tests/components/setup/fixtures/runtime.json")).unwrap();
  let mut mapped=base.clone();mapped["error_socket"]=json!("/preparation/error.sock");mapped["caller_error_socket"]=json!("/caller/error.sock");
  let parsed:mrc_wire_session::submit::RuntimeDefinition=serde_json::from_value(mapped).unwrap();parsed.validate().unwrap();
  for value in [serde_json::Value::Null,json!("relative.sock"),json!("/bad\u{0}socket")]{
   let mut invalid=base.clone();invalid["error_socket"]=json!("/preparation/error.sock");invalid["caller_error_socket"]=value;
   let result=serde_json::from_value::<mrc_wire_session::submit::RuntimeDefinition>(invalid);
   assert!(result.is_err()||result.unwrap().validate().is_err());
  }
  let mut disabled=base;disabled["caller_error_socket"]=json!("/caller/error.sock");
  assert!(serde_json::from_value::<mrc_wire_session::submit::RuntimeDefinition>(disabled).unwrap().validate().is_err());
 }
 #[test]
 fn profile_selection_is_optional_strict_and_part_of_the_public_schema(){
  let original:serde_json::Value=serde_json::from_str(include_str!("../../../tests/components/setup/fixtures/runtime.json")).unwrap();
  let absent:mrc_wire_session::submit::RuntimeDefinition=serde_json::from_value(original.clone()).unwrap();
  absent.validate().unwrap();assert!(absent.error_socket.is_none());
  for value in [json!("/private/error.sock"),json!("relative.sock"),serde_json::Value::Null,json!(42)]{
   let mut profile=original.clone();profile["error_socket"]=value.clone();
   let parsed=serde_json::from_value::<mrc_wire_session::submit::RuntimeDefinition>(profile);
   let valid=parsed.as_ref().is_ok_and(|profile|profile.validate().is_ok());
   assert_eq!(valid,value==json!("/private/error.sock"));
  }
  let schema=protocol::schemas::generated::<mrc_wire_session::submit::RuntimeDefinition>();
  assert!(schema["properties"].get("error_socket").is_some());
 }
 #[tokio::test]
 async fn absence_is_deliberate_disable_and_precancel_does_not_connect(){
  assert!(verify(None,&CancellationToken::new()).await.unwrap().path().is_none());
  let cancel=CancellationToken::new();cancel.cancel();
  assert_eq!(verify(Some(Path::new("/missing/error.sock")),&cancel).await.err().unwrap().code,"cancelled");
 }
 #[tokio::test]
 async fn missing_or_stale_socket_rejects_preparation(){
  let directory=tempfile::tempdir().unwrap();let path=directory.path().join("error.sock");
  let missing=verify(Some(&path),&CancellationToken::new()).await.err().unwrap();
  assert_eq!(missing.facts["phase"],"error_verification");assert!(!missing.uncertain);
  let listener=UnixListener::bind(&path).unwrap();drop(listener);
  assert!(verify(Some(&path),&CancellationToken::new()).await.is_err());
 }
 #[tokio::test]
 async fn only_a_valid_correlated_pong_enables_retention(){
  for response in ["ready","wrong_id","wrong_version","not_ready","malformed"]{
   let directory=tempfile::tempdir().unwrap();let path=directory.path().join("error.sock");
   let listener=UnixListener::bind(&path).unwrap();
   let worker=std::thread::spawn(move||{
    let (mut stream,_)=listener.accept().unwrap();let mut bytes=String::new();
    std::io::BufReader::new(stream.try_clone().unwrap()).read_line(&mut bytes).unwrap();
    let request:protocol::error_store::Request=serde_json::from_str(&bytes).unwrap();
    assert_eq!(request.operation.name(),"ping");
    if response=="malformed"{stream.write_all(b"not-json\n").unwrap();return;}
    let reply=json!({"protocol":"mrc-error-store","version":if response=="wrong_version"{2}else{1},
     "request_id":if response=="wrong_id"{uuid::Uuid::new_v4().to_string()}else{request.request_id},
     "status":"ok","result":{"ready":response!="not_ready"}});
    writeln!(stream,"{reply}").unwrap();
   });
   let result=verify(Some(&path),&CancellationToken::new()).await;
   worker.join().unwrap();
   if response=="ready"{assert_eq!(result.unwrap().path(),Some(path.as_path()));}else{assert!(result.is_err(),"{response}");}
  }
 }
}
