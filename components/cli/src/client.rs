//! Host control and broker attachments, both explicit. No execution output relay.
use crate::failure::Failure;
use crate::connection::Service;
use protocol::{TraceId, output::{Kind,Selection,Record}};
use mrc_wire_host::host;
use mrc_wire_broker::broker;
use std::path::Path;
use tokio::{io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader},net::UnixStream,sync::mpsc,task::JoinSet};
fn failed()->Failure{Failure::new("session_failed",false)}
fn transport(error:std::io::Error)->Failure {
 let reconnect=matches!(error.kind(),std::io::ErrorKind::NotFound|std::io::ErrorKind::ConnectionRefused|std::io::ErrorKind::ConnectionReset|std::io::ErrorKind::ConnectionAborted|std::io::ErrorKind::BrokenPipe|std::io::ErrorKind::UnexpectedEof|std::io::ErrorKind::TimedOut|std::io::ErrorKind::NotConnected);
 Failure::new(if reconnect{"connection_lost"}else{"session_failed"},false).native(error)
}
fn service(mut error:Failure,service:Service)->Failure {
 if error.code=="connection_lost" {
  error.connection=Some(service);
  error.facts.insert("service".into(),serde_json::json!(match service{Service::Host=>"host",Service::Broker=>"broker"}));
 }
 error
}
pub fn trace()->TraceId{uuid::Uuid::new_v4().to_string().parse().expect("UUID")}
async fn send(stream:&mut UnixStream,value:&impl serde::Serialize)->Result<(),Failure>{
 let mut bytes=serde_json::to_vec(value).map_err(|e|failed().native_error(&e))?;bytes.push(b'\n');
 tokio::time::timeout(std::time::Duration::from_secs(5),stream.write_all(&bytes)).await.map_err(|e|transport(std::io::Error::new(std::io::ErrorKind::TimedOut,e)))?.map_err(transport)
}
async fn read<T:serde::de::DeserializeOwned+protocol::validation::Validate>(reader:&mut BufReader<UnixStream>,limit:usize)->Result<T,Failure>{
 let mut bytes=Vec::new();
 (&mut *reader).take(limit as u64+1).read_until(b'\n',&mut bytes).await.map_err(transport)?;
 if bytes.len()<=limit && bytes.last()!=Some(&b'\n'){
  let error=std::io::Error::new(std::io::ErrorKind::UnexpectedEof,"service connection closed before a complete frame");
  if bytes.is_empty(){return Err(transport(error));}
  let mut failure=rejected_reply(&bytes,&error).native(error);
  failure.code="connection_lost".into();return Err(failure);
 }
 if bytes.last()!=Some(&b'\n')||bytes.len()>limit{return Err(rejected_reply(&bytes,&protocol::validation::Invalid("incomplete or oversized service reply")));}
 protocol::codec::decode_detailed(&bytes,limit).map_err(|e|rejected_reply(&bytes,&e))
}
fn rejected_reply(bytes:&[u8],error:&(dyn std::error::Error+'static))->Failure{
 let context=mrc_reporting::Reporter::new("mrc-cli",env!("CARGO_PKG_VERSION")).context(None,None,Some("validate_service_reply".into()));
 let mut failure=failed();
 if let Ok(header)=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"service_reply_invalid","Service reply failed validation",mrc_reporting::native_facts(error)){
  if let Ok(report)=context.bytes(header,protocol::report::Attachment{name:"rejected_reply".into(),source:"service.reply".into(),media_type:"application/octet-stream".into(),representation:protocol::report::Representation::ObservedBytes,transformations:None},bytes,true,protocol::report::EndedBy::Eof){failure.causes.push(report.id().into());}
 }
 failure
}
async fn host_connection(path:&Path,id:TraceId,command:host::Command)->Result<(host::Reply,BufReader<UnixStream>),Failure>{
 let mut stream=UnixStream::connect(path).await.map_err(transport)?;
 let submission=match &command {
  host::Command::QueueData{command}=>command.is_write(),
  other=>!matches!(other,host::Command::LiveSources{..}|host::Command::LiveDiscover{..}|host::Command::Status{}|host::Command::SessionExecution{..}|host::Command::UnitStatus{..}|host::Command::List{..}|host::Command::Inspect{..}|host::Command::MailboxDescribe{..}|host::Command::MailboxInspect{..}|host::Command::ListMailboxes{..}|host::Command::Registrations{}|host::Command::QueueStatus{..}),
 };
 let lost=|mut f:Failure|{if submission{f.uncertain=true;}f};
 let request_id=trace();
 let queue_command=match &command{host::Command::QueueData{command}=>Some(command.clone()),_=>None};
 send(&mut stream,&host::Request{request_id,protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:id,command}).await.map_err(lost)?;
 let mut reader=BufReader::new(stream);
 let response:host::Response=tokio::time::timeout(std::time::Duration::from_secs(5),read(&mut reader,host::MAX_RESPONSE)).await.map_err(|e|lost(transport(std::io::Error::new(std::io::ErrorKind::TimedOut,e))))?.map_err(lost)?;
 if response.trace_id!=id||response.request_id!=request_id{return Err(lost(failed().context("validation","service reply correlation mismatch")));}
 if let host::Reply::Error{code,uncertain}=response.reply{let mut failure=Failure::new(code.as_str(),uncertain);failure.causes.extend(response.report_id);return Err(failure);}
 if let Some(command)=&queue_command {
  let host::Reply::QueueData{result}=&response.reply else{return Err(lost(failed()));};
  command.validate_result(result).map_err(|e|lost(failed().native_error(&e)))?;
 }
 Ok((response.reply,reader))
}
pub async fn control(path:&Path,id:TraceId,command:host::Command)->Result<host::Reply,Failure>{Ok(host_connection(path,id,command).await.map_err(|e|service(e,Service::Host))?.0)}
/// Queue owns submission data requests/results; Host supplies the selected store route.
pub async fn queue_data(path:&Path,command:mrc_wire_host::queue::SubmissionCommand)->Result<mrc_wire_host::queue::SubmissionResult,Failure>{
 let write=command.is_write();
 match control(path,trace(),host::Command::QueueData{command}).await? {
  host::Reply::QueueData{result}=>Ok(result),
  _=>Err(Failure::new("dependency_error",write)),
 }
}
async fn broker_connection(path:&Path,command:broker::Command)->Result<(broker::Reply,BufReader<UnixStream>),Failure>{
 broker_exchange(path,command).await.map_err(|e|service(e,Service::Broker))
}
async fn broker_exchange(path:&Path,command:broker::Command)->Result<(broker::Reply,BufReader<UnixStream>),Failure>{
 let exposure=matches!(&command,broker::Command::Expose{..});
 let changes_state=matches!(&command,broker::Command::Expose{..}|broker::Command::Open{..}|broker::Command::Register{..}|broker::Command::Delete{..});
 let mut stream=UnixStream::connect(path).await.map_err(transport)?;
 let lost=|mut f:Failure|{if changes_state{f.uncertain=true;}f};
 let request_id=trace();
 send(&mut stream,&broker::Request{request_id,protocol:broker::Protocol::MrcBroker,version:broker::VERSION,command}).await.map_err(lost)?;
 let mut reader=BufReader::new(stream);
 let response:broker::Response=tokio::time::timeout(std::time::Duration::from_secs(if exposure{60}else{5}),read(&mut reader,broker::MAX_CONTROL)).await.map_err(|e|lost(transport(std::io::Error::new(std::io::ErrorKind::TimedOut,e))))?.map_err(lost)?;
 if response.request_id!=request_id{return Err(lost(failed().context("validation","service reply correlation mismatch")));}
 if let broker::Reply::Error{effects_uncertain,..}=response.reply{let mut failure=Failure::new("session_failed",effects_uncertain);failure.causes.extend(response.report_id);return Err(failure);}
 Ok((response.reply,reader))
}
/// Subscribe to a frozen activity target through the selected Broker. Peers verify
/// the ingress address because receiver names are local to each Broker.
pub async fn follow_receiver(path:&Path,target:&protocol::output::Target)
 ->Result<BufReader<UnixStream>,Failure> {
 let id=&target.id;
 let (reply,_)=broker_connection(path,broker::Command::Inspect{target_id:id.clone()}).await?;
 if !matches!(reply,broker::Reply::Endpoint{endpoint} if endpoint.target_id==*id && endpoint.socket_path==target.socket_path && endpoint.attach_available){
    return Err(failed().context("target",id));
 }
 let (reply,reader)=broker_connection(path,broker::Command::Attach{target_id:id.clone()}).await?;
 if !matches!(reply,broker::Reply::Attached{target_id} if target_id==*id){return Err(failed());}
 Ok(reader)
}
pub async fn next_output(reader:&mut BufReader<UnixStream>)->Result<Record,Failure>{
 read(reader,protocol::output::MAX_RECORD).await
}

struct Declaration {notes_only:bool,target_id:String,host_socket:String,select:Selection,scope:host::Scope}
pub struct Viewer {pub events:mpsc::Receiver<Result<Record,Failure>>,workers:JoinSet<()>,
 broker_path:std::path::PathBuf,host_path:std::path::PathBuf,declarations:Vec<Declaration>,references:Vec<host::RegistrationRef>}

impl Viewer {
 /// Attach broker-owned receivers, then ask Broker to advertise their selections.
 pub async fn attach(host_path:&Path,broker_path:&Path,receiver:&str,session_id:&str,diagnostics:bool)->Result<Self,Failure>{
  protocol::output::identifier(receiver).map_err(|_|Failure::new("input_invalid",false))?;
  let receiver=receiver_scope(receiver,session_id);
  let (sender,events)=mpsc::channel(2);let mut workers=JoinSet::new();
  let mut declarations=Vec::new();let mut references=Vec::new();
  let selections=[
   ("answers",vec![Kind::Text,Kind::Result,Kind::Lifecycle,Kind::Data],vec!["mrc-run".into(),"mrc-submit".into(),"mrcd".into()],
    ["text","result","lifecycle","selection.resolved","interaction.admitted","conversation.input","conversation.steering","run.control.applied","queue.stop"].into_iter().map(str::to_owned).collect()),
   ("progress",vec![Kind::Data,Kind::Lifecycle],vec!["mrc-consolidate".into(),"mrc-context".into(),"mrc-turn".into(),"mrc-execute".into(),"mrc-tool-exec".into(),"mrc-tool-tmux".into(),"mrc-flow".into()],
    ["consolidation.synthesis","consolidation.publication","context.prepared","provider.dispatch","provider.http","provider.retry","tool.call","shell.execution","shell.output","terminal.opened","progress"].into_iter().map(str::to_owned).collect()),
   ("consolidations",vec![Kind::Result],vec!["mrc-consolidate".into()],vec![]),
   ("messages",vec![Kind::Error,Kind::Warning],vec![],vec![]),
   ("stats",vec![Kind::Data],vec!["mrc-context".into(),"mrc-run".into(),"mrc-turn".into()],vec!["context.stats".into(),"run.stats".into(),"turn.stats".into()]),
   ("diagnostics",vec![Kind::Diagnostic],vec![],vec![]),
  ];
  for (suffix,kinds,components,surfaces) in selections {
   let target_id=format!("{receiver}.{suffix}");
   let (reply,_)=broker_connection(broker_path,broker::Command::Open{target_id:target_id.clone()}).await?;
   let broker::Reply::Opened{target_id:opened,socket_path}=reply else{return Err(failed())};if opened!=target_id{return Err(failed());}
   // Keep the full diagnostics route available to other observers. Quiet terminals
   // consume model notes and discard other raw diagnostics before UI dispatch.
   let notes_only=suffix=="diagnostics" && !diagnostics;
   attach_consumer(broker_path,&target_id,&mut workers,&sender,notes_only).await?;
   let declaration=Declaration{notes_only,target_id:target_id.clone(),host_socket:host_path.to_str().ok_or_else(failed)?.to_owned(),select:Selection{kinds,components,surfaces,..Default::default()},scope:host::Scope::Session{session_id:session_id.into()}};
   let reference=advertise(broker_path,&declaration).await?;
   if reference.socket_path!=socket_path{return Err(failed());}
   declarations.push(declaration);references.push(reference);
  }
  Ok(Self{events,workers,broker_path:broker_path.into(),host_path:host_path.into(),declarations,references})
 }
 /// Reopen the same Broker endpoints and replace only this client's consumers.
 /// Open is idempotent by target ID. No execution or control is resubmitted.
 pub async fn reconnect_output(&mut self)->Result<(),Failure>{
  let(sender,events)=mpsc::channel(2);let mut workers=JoinSet::new();
  for declaration in &self.declarations {
   let target_id=declaration.target_id.clone();
   let(reply,_)=broker_connection(&self.broker_path,broker::Command::Open{target_id:target_id.clone()}).await?;
   if !matches!(reply,broker::Reply::Opened{target_id:ref id,..} if id==&target_id){return Err(failed());}
   attach_consumer(&self.broker_path,&target_id,&mut workers,&sender,declaration.notes_only).await?;
  }
  self.workers.abort_all();while self.workers.join_next().await.is_some(){}
  self.workers=workers;self.events=events;
  Ok(())
 }
 /// Reassert the existing selection through Broker, which owns Host presence.
 pub async fn refresh_registrations(&mut self)->Result<(),Failure>{
  let mut references=Vec::new();
  for declaration in &self.declarations {references.push(advertise(&self.broker_path,declaration).await?);}
  self.references=references;Ok(())
 }
 /// Only a definite pre-admission registration refusal is retryable. Never
 /// resubmit after an ambiguous transport outcome or another execution error.
 pub async fn submit(&mut self,id:TraceId,invocation:host::Invocation,session_id:String,mailbox:bool)->Result<host::Reply,Failure>{
  let command=|references|host::Command::Submit{invocation:invocation.clone(),session_id:Some(session_id.clone()),mailbox,required_registrations:references};
  match control(&self.host_path,id,command(self.references.clone())).await {
   Err(failure) if failure.code.as_str()=="registration_missing" && !failure.uncertain=>{
    self.refresh_registrations().await?;
    control(&self.host_path,id,command(self.references.clone())).await
   },result=>result,
  }
 }
 pub async fn close(mut self){self.workers.abort_all();while self.workers.join_next().await.is_some(){}}
}
async fn attach_consumer(path:&Path,id:&str,workers:&mut JoinSet<()>,sender:&mpsc::Sender<Result<Record,Failure>>,notes_only:bool)->Result<(),Failure>{
 let (reply,reader)=broker_connection(path,broker::Command::Attach{target_id:id.to_owned()}).await?;
 if !matches!(reply,broker::Reply::Attached{target_id} if target_id==id){return Err(failed());}
 receive(workers,sender.clone(),id.to_owned(),reader,notes_only);
 Ok(())
}
fn receive(workers:&mut JoinSet<()>,sender:mpsc::Sender<Result<Record,Failure>>,expected:String,mut reader:BufReader<UnixStream>,notes_only:bool){
 workers.spawn(async move {
  loop {
   let received=read::<Record>(&mut reader,protocol::output::MAX_RECORD).await.map_err(|e|service(e,Service::Broker));
   let received=received.and_then(|r|if r.target_id==expected{Ok(r)}else{Err(failed())});
   if notes_only && received.as_ref().is_ok_and(|r|!mrc_wire_scratch::tool_inform::is_note(r)) {continue;}
   let done=received.is_err();if sender.send(received).await.is_err()||done{break;}
  }
 });
}
async fn advertise(path:&Path,declaration:&Declaration)->Result<host::RegistrationRef,Failure>{
 let (reply,_)=broker_connection(path,broker::Command::Register{target_id:declaration.target_id.clone(),host_socket:declaration.host_socket.clone(),select:declaration.select.clone(),scope:declaration.scope.clone()}).await?;
 match reply{broker::Reply::Registered{target_id,socket_path,reference} if target_id==declaration.target_id && socket_path==reference.socket_path=>Ok(reference),_=>Err(failed())}
}
impl Drop for Viewer {fn drop(&mut self){self.workers.abort_all();}}
/// Commission an export owned by Broker, independent of this connection's lifetime.
pub async fn expose(path:&Path,target_id:String,export_id:String,export:protocol::interfaces::ssh::Export)->Result<String,Failure>{
 let (opened,_)=broker_connection(path,broker::Command::Open{target_id:target_id.clone()}).await?;
 if !matches!(opened,broker::Reply::Opened{target_id:ref id,..} if id==&target_id){return Err(failed());}
 let (reply,_)=broker_connection(path,broker::Command::Expose{target_id:target_id.clone(),export_id:export_id.clone(),export}).await?;
 match reply{broker::Reply::Exposed{socket_path,target_id:id,export_id:eid} if id==target_id && eid==export_id=>Ok(socket_path),_=>Err(failed())}
}

/// Stable receiver identities include the session without assuming session IDs are
/// UUIDs or valid output identifiers. Hashing bounds the public target ID.
fn receiver_scope(receiver:&str,session_id:&str)->String {
 use sha2::{Digest,Sha256};
 let mut hash=Sha256::new();hash.update(receiver.as_bytes());hash.update([0]);hash.update(session_id.as_bytes());
 // Keep 128 bits of identity so Broker's socket filename also fits the
 // Unix socket path bound in the standard per-user data directory.
 format!("cli.{:x}",hash.finalize())[..36].to_owned()
}

#[cfg(test)]
mod scope_tests {
 use super::*;
 #[test]
 fn receivers_are_stable_session_scoped_and_bounded(){
  let a=receiver_scope("cli","a");
  assert_eq!(a,receiver_scope("cli","a"));
  assert_ne!(a,receiver_scope("cli","b"));
  assert_ne!(a,receiver_scope("other","a"));
  assert_ne!(receiver_scope("ab","c"),receiver_scope("a","bc"));
  protocol::output::identifier(&format!("{}.answers",receiver_scope("cli",&"日本語".repeat(80)))).unwrap();
  for suffix in ["answers","consolidations","messages","stats","diagnostics"] {
   let path=format!("/home/x/.local/state/mrc/broker/out-{a}.{suffix}.sock");
   std::os::unix::net::SocketAddr::from_pathname(path).unwrap();
  }
 }
}

#[cfg(test)]
mod presence_tests {
 use super::*;
 use protocol::interfaces::invocation::Endpoint;
 use tokio::net::UnixListener;
 use std::time::Duration;
 fn reference(path:&str)->host::RegistrationRef{host::RegistrationRef{socket_path:path.into(),presence_id:trace(),registration_id:trace()}}
 async fn host_request(listener:&UnixListener)->(host::Request,UnixStream){
  let(stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);
  let request=read(&mut reader,host::MAX_REQUEST).await.unwrap();(request,reader.into_inner())
 }
 #[tokio::test]
 async fn definite_registration_refusal_refreshes_desired_spec_and_retries_same_trace(){
  let dir=tempfile::tempdir().unwrap();let hp=dir.path().join("host.sock");let bp=dir.path().join("broker.sock");
  let host_listener=UnixListener::bind(&hp).unwrap();let broker_listener=UnixListener::bind(&bp).unwrap();
  let old=reference("/tmp/test.sock");let initial=old.clone();let new=reference("/tmp/test.sock");let expected=new.clone();let id=trace();
  let host=tokio::spawn(async move{
   let(first,mut stream)=host_request(&host_listener).await;assert_eq!(first.trace_id,id);
   let host::Command::Submit{required_registrations,..}=first.command else{panic!("submit")};assert_eq!(required_registrations,vec![old]);
   send(&mut stream,&host::Response{request_id:first.request_id,report_id:Some(uuid::Uuid::new_v4().to_string()),protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:id,reply:host::Reply::Error{code:"registration_missing".parse().unwrap(),uncertain:false}}).await.unwrap();
   let(second,mut stream)=host_request(&host_listener).await;assert_eq!(second.trace_id,id);
   let host::Command::Submit{required_registrations,..}=second.command else{panic!("submit")};assert_eq!(required_registrations,vec![expected]);
   send(&mut stream,&host::Response{request_id:second.request_id,report_id:None,protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:id,reply:host::Reply::Submitted{invocation_id:id}}).await.unwrap();
  });
  let broker=tokio::spawn(async move{
   let(stream,_)=broker_listener.accept().await.unwrap();let mut reader=BufReader::new(stream);
   let request:broker::Request=read(&mut reader,broker::MAX_CONTROL).await.unwrap();
   let broker::Command::Register{target_id,scope,..}=request.command else{panic!("register")};assert_eq!(scope,host::Scope::Session{session_id:"goal".into()});
   send(reader.get_mut(),&broker::Response{request_id:request.request_id,report_id:None,protocol:broker::Protocol::MrcBroker,version:broker::VERSION,reply:broker::Reply::Registered{target_id,socket_path:new.socket_path.clone(),reference:new}}).await.unwrap();
  });
  let(_,events)=mpsc::channel(1);
  let mut viewer=Viewer{events,workers:JoinSet::new(),broker_path:bp,host_path:hp.clone(),declarations:vec![Declaration{notes_only:false,target_id:"test".into(),host_socket:hp.display().to_string(),select:Selection{kinds:vec![Kind::Data],..Default::default()},scope:host::Scope::Session{session_id:"goal".into()}}],references:vec![initial]};
  let invocation=host::Invocation{reporting_component:None,retention:Default::default(),endpoint:Endpoint{client:None,ssh:None, discovery:None,command:"/bin/true".into(),args:vec![]},cwd:None,payload:serde_json::json!({})};
  assert!(matches!(viewer.submit(id,invocation,"goal".into(),false).await.unwrap(),host::Reply::Submitted{invocation_id} if invocation_id==id));
  host.await.unwrap();broker.await.unwrap();
 }
 #[tokio::test]
 async fn lost_submission_reply_is_uncertain_and_never_retried(){
  let dir=tempfile::tempdir().unwrap();let hp=dir.path().join("host.sock");let listener=UnixListener::bind(&hp).unwrap();
  let id=trace();let server=tokio::spawn(async move{
   let(_,stream)=host_request(&listener).await;drop(stream);
   assert!(tokio::time::timeout(Duration::from_millis(100),listener.accept()).await.is_err());
  });
  let(_,events)=mpsc::channel(1);let mut viewer=Viewer{events,workers:JoinSet::new(),broker_path:dir.path().join("unused.sock"),host_path:hp,declarations:vec![],references:vec![]};
  let invocation=host::Invocation{reporting_component:None,retention:Default::default(),endpoint:Endpoint{client:None,ssh:None, discovery:None,command:"/bin/true".into(),args:vec![]},cwd:None,payload:serde_json::json!({})};
  let error=viewer.submit(id,invocation,"goal".into(),false).await.err().unwrap();
  assert!(error.uncertain);assert_eq!(error.connection,Some(Service::Host));
  server.await.unwrap();
 }
}

#[cfg(test)]
mod connection_tests {
 use super::*;
 #[tokio::test]
 async fn incompatible_host_is_not_a_reconnectable_transport_failure(){
  let dir=tempfile::tempdir().unwrap();let path=dir.path().join("host.sock");
  let listener=tokio::net::UnixListener::bind(&path).unwrap();
  let server=tokio::spawn(async move {
   let(stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);
   let request:host::Request=read(&mut reader,host::MAX_REQUEST).await.unwrap();
   send(reader.get_mut(),&host::Response{request_id:request.request_id,report_id:None,protocol:host::HostProtocol::MrcHost,version:host::VERSION-1,trace_id:request.trace_id,reply:host::Reply::Status{active:vec![]}}).await.unwrap();
   assert!(tokio::time::timeout(std::time::Duration::from_millis(100),listener.accept()).await.is_err());
  });
  let error=control(&path,trace(),host::Command::Status{}).await.err().unwrap();
  assert!(error.connection.is_none());assert!(!error.uncertain);
  server.await.unwrap();
 }
 #[tokio::test]
 async fn absent_services_are_identified_without_claiming_mutation_uncertainty(){
  let dir=tempfile::tempdir().unwrap();let path=dir.path().join("absent.sock");
  let error=control(&path,trace(),host::Command::Cancel{invocation_id:trace()}).await.err().unwrap();
  assert_eq!(error.connection,Some(Service::Host));assert!(!error.uncertain);
  let error=broker_connection(&path,broker::Command::List{}).await.err().unwrap();
  assert_eq!(error.connection,Some(Service::Broker));assert!(!error.uncertain);
 }
 #[test]
 fn permission_and_protocol_errors_are_not_reconnectable(){
  assert!(service(transport(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),Service::Host).connection.is_none());
  assert!(service(failed(),Service::Broker).connection.is_none());
 }
}

#[cfg(test)]
mod broker_error_tests {
 use super::*;
 #[tokio::test]
 async fn broker_error_uncertainty_survives_the_client_boundary(){
  for effects_uncertain in [false,true] {
   let dir=tempfile::tempdir().unwrap();let path=dir.path().join("broker");
   let listener=tokio::net::UnixListener::bind(&path).unwrap();
   let server=tokio::spawn(async move {
    let (stream,_)=listener.accept().await.unwrap();let mut reader=BufReader::new(stream);
    let request:broker::Request=read(&mut reader,broker::MAX_CONTROL).await.unwrap();
    send(reader.get_mut(),&broker::Response{request_id:request.request_id,report_id:Some(uuid::Uuid::new_v4().to_string()),protocol:broker::Protocol::MrcBroker,version:broker::VERSION,
     reply:broker::Reply::Error{code:"export_unavailable".into(),effects_uncertain}}).await.unwrap();
   });
   let error=broker_connection(&path,broker::Command::List{}).await.err().unwrap();
   assert_eq!(error.uncertain,effects_uncertain);
   server.await.unwrap();
  }
 }
}
