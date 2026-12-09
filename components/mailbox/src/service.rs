//! Bounded in-memory service. No scheduling, component command interpretation,
//! model work, durable replay, or Host dependency.
use crate::queue::Queue;
use protocol::{interfaces::mailbox::*, interfaces::ssh::{Connection,Export}};
use std::{collections::{BTreeMap},io,path::{Path,PathBuf},sync::{Arc,Mutex},os::unix::fs::PermissionsExt};
use tokio::{net::{UnixListener,UnixStream},io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader},task::JoinSet};
use tokio_util::sync::CancellationToken;
use mrc_invocation::forward::Forward;

const MAX_INSTANCES:usize=4096;
const MAX_SETS:usize=65536;
#[derive(Default)] struct Route {closed:bool,cleanup_error:Option<Arc<io::Error>>,export:Option<(Connection,Export,Forward,tempfile::TempDir)>}
impl Route {
 async fn ensure(&mut self,connection:&Connection,socket:&Path,context:mrc_reporting::Context)->io::Result<String>{
  if self.closed{return Err(io::Error::other("mailbox route retired"));}
  if let Some((selected,export,forward,_))=&mut self.export{
   if selected!=connection||!forward.alive(){return Err(io::Error::other("mailbox route conflict"));}
   return Ok(export.remote_socket.to_string_lossy().into_owned());
  }
  let directory=tempfile::Builder::new().prefix("mrc-mailbox-").tempdir()?;
  let (export,forward)=mrc_invocation::forward::allocated(connection,directory.path(),socket,context).await?;
  let path=export.remote_socket.to_string_lossy().into_owned();self.export=Some((connection.clone(),export,forward,directory));Ok(path)
 }
 async fn close(&mut self)->io::Result<()>{
  self.closed=true;
  if let Some(error)=&self.cleanup_error{return Err(io::Error::other(error.clone()));}
  let mut result=Ok(());
  if let Some((_,_,mut forward,directory))=self.export.take(){
   if let Err(error)=forward.stop().await{report("control_transport_failed",&error);result=Err(error);}
   if let Err(error)=directory.close(){report("service_cleanup_failed",&error);result=Err(error);}
  }
  match result{Ok(())=>Ok(()),Err(error)=>{let error=Arc::new(error);self.cleanup_error=Some(error.clone());Err(io::Error::other(error))}}
 }
}
struct Entry {instance_id:protocol::TraceId,set_id:Option<Reference>,description:Option<LiveDescription>,queue:Queue,route:Arc<tokio::sync::Mutex<Route>>,changed:Arc<tokio::sync::Notify>}
#[derive(Default)] struct DiscoverySet {revision:u64,closed:bool,changed:Arc<tokio::sync::Notify>}
struct State {entries:BTreeMap<Reference,Entry>,sets:BTreeMap<Reference,DiscoverySet>,service_id:protocol::TraceId,allocated:u64}
impl Default for State {
 fn default()->Self{Self{entries:BTreeMap::new(),sets:BTreeMap::new(),service_id:mrc_reporting::fresh_id().parse().expect("UUID"),allocated:0}}
}
impl State {
 fn allocate(&mut self)->Result<Reference,&'static str>{
  let next=self.allocated.checked_add(1).ok_or("response_limit")?;
  self.allocated=next;
  Ok(Reference{service_id:self.service_id,allocation:next.try_into().expect("positive allocation")})
 }
 fn snapshot(&self,id:Reference)->Option<DiscoverySnapshot>{
  let set=self.sets.get(&id)?;
  Some(DiscoverySnapshot{cursor:DiscoveryCursor{set_id:id,revision:set.revision},closed:set.closed,
   members:self.entries.iter().filter(|(_,e)|e.set_id==Some(id)).map(|(key,e)|DiscoveryMember{
    mailbox_id:*key,instance_id:e.instance_id,component:e.queue.component.clone(),closed:e.queue.closed,description:e.description.clone(),
   }).collect()})
 }
 fn changed(&mut self,id:Option<Reference>){
  if let Some(set)=id.and_then(|id|self.sets.get_mut(&id)){
   set.revision=set.revision.checked_add(1).expect("discovery revision overflow");set.changed.notify_waiters();
  }
 }
}
type Shared=Arc<Mutex<State>>;
fn report(code:&str,error:&io::Error){let c=mrc_reporting::Reporter::new("mrc-mailbox",env!("CARGO_PKG_VERSION")).context(None,None,None);let _=c.error(code,"Mailbox service operation failed",mrc_reporting::io_facts(error),None,true);}
fn error(code:&str)->Reply{Reply::Error{code:code.parse().expect("Wire code"),uncertain:false}}

fn command_info(command:&Command)->(&'static str,bool){match command {
 Command::Ping=>("ping",true),Command::Discover{..}=>("discover",true),
 Command::Describe{..}=>("describe",true),Command::Observe{..}=>("observe",true),
 Command::Inspect{..}=>("inspect",true),Command::AwaitConsumption{..}=>("await_consumption",true),
 Command::PublishPosition{..}=>("publish_position",false), Command::WaitRead{..}=>("wait_read",true),
 Command::Read{finish_if_empty,..}=>("read",!*finish_if_empty),
 Command::Create{..}=>("create",false),Command::CreateSet{..}=>("create_set",false),
 Command::CloseSet{..}=>("close_set",false),Command::RemoveSet{..}=>("remove_set",false),
 Command::PublishDescription{..}=>("publish_description",false),Command::Submit{..}=>("submit",false),
 Command::Respond{..}=>("respond",false),Command::ReleaseSubmission{..}=>("release_submission",false),
 Command::Ack{..}=>("ack",false),Command::Close{..}=>("close",false),
 Command::Retire{..}=>("retire",false),Command::Remove{..}=>("remove",false),Command::Route{..}=>("route",false),
}}

// Only these bounded, side-effect-free waits may be dropped on disconnect.
// In particular Read { finish_if_empty: true } is a mutation, not observation.
fn cancellable_poll(command:&Command)->bool{matches!(command,
 Command::WaitRead{wait_ms,..}|Command::Discover{wait_ms,..}|Command::Observe{wait_ms,..}|Command::AwaitConsumption{wait_ms,..} if *wait_ms>0)}

fn request_transport_report(request:&Request,owner:bool,phase:&str,native:Option<&io::Error>)->io::Result<(mrc_reporting::Context,protocol::report::Report)> {
 let(operation,read_only)=command_info(&request.command);
 let disconnected=read_only&&native.is_none_or(|error|matches!(error.kind(),io::ErrorKind::BrokenPipe|io::ErrorKind::ConnectionReset|io::ErrorKind::ConnectionAborted));
 let context=mrc_reporting::Reporter::new("mrc-mailbox",env!("CARGO_PKG_VERSION"))
  .context(Some(request.trace_id),Some(request.request_id.to_string()),Some(operation.into()));
 let mut facts=native.map(mrc_reporting::io_facts).unwrap_or_default();
 let submission_id=match &request.command {
  Command::Observe{correlation,..}|Command::Respond{correlation,..}|Command::ReleaseSubmission{correlation}=>Some(correlation.submission_id),
  Command::Submit{submission_id,..}|Command::AwaitConsumption{submission_id,..}=>Some(*submission_id),_=>None,
 };
 facts.extend(serde_json::json!({"mailbox_id":request.command.mailbox(),"set_id":request.command.set(),
  "instance_id":request.command.instance(),"submission_id":submission_id,"owner_connection":owner,"read_only":read_only,
  "phase":phase,"reply_delivery":"unconfirmed","reply_attempted":phase=="reply_delivery",
  "observation_cancelled":phase=="observer_wait","effects_scope":"mailbox_request","effects_uncertain":!read_only,"replayed":false,
  "body_excluded":"Mailbox payload is owned by its consumer"}).as_object().expect("facts").clone());
 if native.is_none(){facts.insert("disconnect_evidence".into(),"socket_hangup".into());}
 // Do not infer approval expiry or the caller's reason for abandoning a wait.
 // A failed write may have sent a prefix: delivery is unconfirmed, not absent.
 let(level,code,message)=if disconnected {
  (protocol::report::Level::Warning,"observer_disconnected","Mailbox observer disconnected before confirmed reply delivery")
 }else{
  (protocol::report::Level::Error,"control_transport_failed","Mailbox request transport failed")
 };
 let header=context.header(level,protocol::report::Disposition::Observation,code,message,facts)?;
 Ok((context,header))
}
fn request_transport_error(request:&Request,owner:bool,phase:&str,native:Option<&io::Error>)->io::Result<()> {
 let(context,header)=request_transport_report(request,owner,phase,native)?;
 // Recoverable disconnects remain on standard Reporting for the observing
 // boundary to retain. Reporting failure must not become apparent success.
 context.emit(header).map(|_|())
}

async fn observer_disconnect(stream:&UnixStream)->io::Result<()> {
 use std::os::fd::AsRawFd;
 // Read readiness covers EOF/full close without reading or logging extra bytes.
 stream.readable().await?;
 loop {
  // EOF alone includes shutdown(Write), whose peer may still read our reply.
  // POLLHUP is full socket hangup. A zero-time poll never blocks the runtime;
  // after half-close/spurious readability use a bounded sleep, not a busy loop.
  let mut event=libc::pollfd{fd:stream.as_raw_fd(),events:0,revents:0};
  // SAFETY: event is one initialized pollfd; the borrowed stream keeps its
  // descriptor alive throughout this nonblocking call. No socket bytes change.
  let result=unsafe{libc::poll(&mut event,1,0)};
  if result<0 {
   let error=io::Error::last_os_error();if error.kind()!=io::ErrorKind::Interrupted{return Err(error);}
  }else{
   if event.revents&libc::POLLNVAL!=0{return Err(io::Error::from_raw_os_error(libc::EBADF));}
   if event.revents&libc::POLLERR!=0 {
    if let Some(error)=stream.take_error()?{return Err(error);}
    return Err(io::Error::other("mailbox observer socket error without native cause"));
   }
   if event.revents&libc::POLLHUP!=0{return Ok(());}
  }
  tokio::time::sleep(std::time::Duration::from_millis(20)).await;
 }
}

fn dispatch(state:&Shared,command:Command,owner:bool)->Reply{
 if command.owner_only()&&!owner{return error("input_invalid");}
 if matches!(command,Command::Respond{..}|Command::PublishPosition{..})&&owner{return error("input_invalid");}
 let mut state=state.lock().expect("mailbox state");
 match command {
  Command::Ping=>Reply::Accepted,
  Command::CreateSet{}=>{
   if state.sets.len()>=MAX_SETS{return error("response_limit");}
   let set_id=match state.allocate(){Ok(id)=>id,Err(e)=>return error(e)};
   state.sets.insert(set_id,DiscoverySet::default());Reply::CreatedSet{set_id}
  },
  Command::RemoveSet{set_id}=>{
   let Some(set)=state.sets.get(&set_id)else{return error("not_found");};
   if !set.closed||state.entries.values().any(|e|e.set_id==Some(set_id)){return error("conflict");}
   let set=state.sets.remove(&set_id).expect("checked set");set.changed.notify_waiters();Reply::Accepted
  },
  Command::CloseSet{set_id}=>{
   let Some(set)=state.sets.get_mut(&set_id)else{return error("not_found");};
   if !set.closed {
    set.closed=true;
    state.changed(Some(set_id));
   }
   Reply::Accepted
  },
  Command::Create{instance_id,component,set_id}=>{
   if state.entries.values().any(|e|e.instance_id==instance_id){return error("conflict");}
   if state.entries.len()>=MAX_INSTANCES{return error("response_limit");}
   let mailbox_id=match state.allocate(){Ok(id)=>id,Err(e)=>return error(e)};
   if let Some(id)=set_id {
    let Some(mut snapshot)=state.snapshot(id)else{return error("not_found");};
    if snapshot.closed{return error("conflict");}
    snapshot.cursor.revision+=1;
    snapshot.members.push(DiscoveryMember{mailbox_id,instance_id,component:component.clone(),closed:false,description:None});
    if protocol::validation::Validate::validate(&snapshot).is_err(){return error("response_limit");}
   }
   state.entries.insert(mailbox_id,Entry{instance_id,set_id,description:None,queue:Queue::new(component),route:Default::default(),changed:Default::default()});state.changed(set_id);Reply::Created{mailbox_id,instance_id}
  },
  command=>{
   let id=command.instance().expect("instance operation");
   let mailbox_id=command.mailbox().expect("mailbox operation");
   let Some(entry)=state.entries.get(&mailbox_id).filter(|e|e.instance_id==id)else{return error("not_found");};
   let set_id=entry.set_id;
   let set_closed=set_id.is_some_and(|id|state.sets[&id].closed);
   if set_closed&&matches!(command,Command::Submit{..}|Command::PublishDescription{..}){return error("session_failed");}
   if let Command::PublishDescription{description,..}=&command {
    if entry.queue.closed||entry.description.is_some(){return error("conflict");}
    if let Some(set)=set_id {
     let mut snapshot=state.snapshot(set).expect("member set");
     snapshot.cursor.revision+=1;
     let member=snapshot.members.iter_mut().find(|m|m.mailbox_id==mailbox_id).expect("member");
     member.component=description.component.clone();member.description=Some(description.clone());
     if protocol::validation::Validate::validate(&snapshot).is_err(){return error("response_limit");}
    }
   }
   let service_remaining=protocol::interfaces::mailbox::MAX_SERVICE_BYTES.saturating_sub(state.entries.values().map(|e|e.queue.bytes()).sum::<usize>());
   let entry=state.entries.get_mut(&mailbox_id).expect("entry");
   let was_closed=entry.queue.closed;
   let publishing=matches!(command,Command::PublishDescription{..});
   let reply=match command {
    Command::PublishDescription{description,..}=>{
     entry.queue.component=description.component.clone();entry.description=Some(description);Reply::Accepted
    },
    Command::Describe{..}=>Reply::Description{mailbox_id,instance_id:id,component:entry.queue.component.clone(),closed:entry.queue.closed,description:entry.description.clone()},
    Command::Submit{submission_id,interface,version,command,..}=>{
     entry.changed.notify_waiters();
     if let Some(description)=&entry.description{entry.queue.submit(mailbox_id,id,submission_id,description,interface,version,command,service_remaining).map(|_|Reply::Accepted).unwrap_or_else(error)}else{error("conflict")}
    },
    Command::Respond{correlation,outcome}=>{
     let result=entry.queue.respond(&correlation,outcome).map(|_|Reply::Accepted).unwrap_or_else(error);
     entry.changed.notify_waiters();result
    },
    Command::Observe{correlation,..}=>entry.queue.observe(&correlation).map(|observation|Reply::Observation{observation}).unwrap_or_else(error),
    Command::ReleaseSubmission{correlation}=>{
     let result=entry.queue.release_submission(&correlation).map(|_|Reply::Accepted).unwrap_or_else(error);
     entry.changed.notify_waiters();result
    },
    Command::PublishPosition{position,..}=>{
     if entry.queue.closed{return error("conflict");}
     entry.queue.publish(position,service_remaining).map(|_|Reply::Accepted).unwrap_or_else(error)
    },
    Command::Inspect{..}=>entry.queue.snapshot(mailbox_id,id),
    Command::Close{..}=>{entry.queue.closed=true;entry.changed.notify_waiters();Reply::Accepted},
    Command::Read{finish_if_empty,..}=>{if finish_if_empty{entry.queue.finish_if_empty();entry.changed.notify_waiters();}entry.queue.snapshot(mailbox_id,id)},
    Command::Ack{submission_ids,..}=>{let result=entry.queue.ack(&submission_ids).map(|_|Reply::Accepted).unwrap_or_else(error);entry.changed.notify_waiters();result},
    _=>unreachable!("asynchronous operation"),
   };
   if was_closed!=entry.queue.closed||publishing&&matches!(reply,Reply::Accepted){state.changed(set_id);}
   reply
  }
 }
}

async fn execute(state:Shared,request:&Request,owner:bool,consumer:&Path)->(Reply,Option<String>){
 let context=mrc_reporting::Reporter::new("mrc-mailbox",env!("CARGO_PKG_VERSION")).context(Some(request.trace_id),Some(request.request_id.to_string()),Some(command_info(&request.command).0.into()));
 let facts=|e:&io::Error|{let mut facts=mrc_reporting::io_facts(e);facts.insert("mailbox_id".into(),serde_json::json!(request.command.mailbox()));facts.insert("instance_id".into(),serde_json::json!(request.command.instance()));facts};
 if request.command.owner_only()&&!owner{return(error("input_invalid"),None);}
 match &request.command {
  Command::Observe{correlation,wait_ms}=>{
   let changed={let state=state.lock().expect("mailbox state");let Some(entry)=state.entries.get(&correlation.mailbox_id).filter(|e|e.instance_id==correlation.instance_id)else{return(error("not_found"),None);};entry.changed.clone()};
   let deadline=tokio::time::Instant::now()+std::time::Duration::from_millis(*wait_ms as u64);
   loop {
    let notified=changed.notified();tokio::pin!(notified);notified.as_mut().enable();
    let reply=dispatch(&state,Command::Observe{correlation:correlation.clone(),wait_ms:0},owner);
    match &reply {
     Reply::Observation{observation}=>if observation.closed||!observation.response_promised||observation.outcome.is_some()||tokio::time::Instant::now()>=deadline{return(reply,None);},
     _=>return(reply,None),
    }
    let _=tokio::time::timeout_at(deadline,&mut notified).await;
   }
  },
  Command::Discover{set_id,after,wait_ms}=>{
   let changed={let state=state.lock().expect("mailbox state");let Some(set)=state.sets.get(&set_id)else{return(error("not_found"),None);};set.changed.clone()};
   let deadline=tokio::time::Instant::now()+std::time::Duration::from_millis(*wait_ms as u64);
   loop {
    let notified=changed.notified();tokio::pin!(notified);notified.as_mut().enable();
    let Some(snapshot)=state.lock().expect("mailbox state").snapshot(*set_id)else{return(error("not_found"),None);};
    if after.as_ref().is_some_and(|c|c.revision>snapshot.cursor.revision){return(error("conflict"),None);}
    if snapshot.closed||after.as_ref()!=Some(&snapshot.cursor)||tokio::time::Instant::now()>=deadline{return(Reply::Discovery{snapshot},None);}
    let _=tokio::time::timeout_at(deadline,&mut notified).await;
   }
  },
  Command::WaitRead{mailbox_id,instance_id,known,wait_ms}=>{
   let changed={let state=state.lock().expect("mailbox state");let Some(entry)=state.entries.get(mailbox_id).filter(|e|e.instance_id==*instance_id) else{return(error("not_found"),None);};entry.changed.clone()};
   let deadline=tokio::time::Instant::now()+std::time::Duration::from_millis(u64::from(*wait_ms));
   loop {
    let notified=changed.notified();tokio::pin!(notified);notified.as_mut().enable();
    let snapshot=dispatch(&state,Command::Read{mailbox_id:*mailbox_id,instance_id:*instance_id,finish_if_empty:false},owner);
    match &snapshot {
     Reply::Snapshot{closed,pending,..} if !*closed && !pending.iter().any(|m|!known.contains(&m.submission_id))
       && tokio::time::Instant::now()<deadline=>{let _=tokio::time::timeout_at(deadline,notified).await;},
     _=>return(snapshot,None),
    }
   }
  },
  Command::AwaitConsumption{mailbox_id,instance_id,submission_id,wait_ms}=>{
   let changed={let state=state.lock().expect("mailbox state");let Some(entry)=state.entries.get(mailbox_id).filter(|e|e.instance_id==*instance_id) else{return(error("not_found"),None);};entry.changed.clone()};
   let deadline=tokio::time::Instant::now()+std::time::Duration::from_millis(*wait_ms as u64);
   loop {
    let notified=changed.notified();tokio::pin!(notified);notified.as_mut().enable();
    let snapshot=dispatch(&state,Command::Inspect{mailbox_id:*mailbox_id,instance_id:*instance_id},true);
    match &snapshot {
     Reply::Snapshot{closed,acknowledged,pending,..}=>{
      if *closed||acknowledged.contains(submission_id)||tokio::time::Instant::now()>=deadline{return(snapshot,None);}
      if !pending.iter().any(|m|m.submission_id==*submission_id){return(error("not_found"),None);}
     },_=>return(snapshot,None),
    }
    let _=tokio::time::timeout_at(deadline,&mut notified).await;
   }
  },
  Command::Route{mailbox_id,instance_id,connection}=>{
   let route={let state=state.lock().expect("mailbox state");let Some(entry)=state.entries.get(mailbox_id).filter(|e|e.instance_id==*instance_id) else{return(error("not_found"),None);};if entry.queue.closed{return(error("conflict"),None);}entry.route.clone()};
   // This task is retained by the service even if the requester disconnects.
   match route.lock().await.ensure(connection,consumer,context.clone()).await{
    Ok(socket_path)=>(Reply::Routed{mailbox_id:*mailbox_id,instance_id:*instance_id,socket_path},None),
    Err(e)=>{let report=context.error("control_transport_failed","Mailbox socket exposure failed",facts(&e),None,true).ok().map(|r|r.id().to_owned());(Reply::Error{code:"dependency_error".parse().unwrap(),uncertain:true},report)},
   }
  },
  Command::Retire{mailbox_id,instance_id}|Command::Remove{mailbox_id,instance_id}=>{
   let removing=matches!(request.command,Command::Remove{..});
   let route={
    let mut state=state.lock().expect("mailbox state");
    let Some(entry)=state.entries.get_mut(mailbox_id).filter(|e|e.instance_id==*instance_id)else{return(error("not_found"),None);};
    if removing&&!entry.queue.closed{return(error("conflict"),None);}
    let changed=!entry.queue.closed;entry.queue.closed=true;entry.changed.notify_waiters();
    let route=entry.route.clone();let set=entry.set_id;if changed{state.changed(set);}route
   };
   // The route lock excludes allocation through final release. A queued Route
   // can only see the closed route; it cannot resurrect a removed entry.
   let mut route=route.lock().await;
   if removing {
    if !route.closed{return(error("conflict"),None);}
    if let Some(e)=&route.cleanup_error{
     let report=context.error("control_transport_failed","Mailbox release refused after incomplete retirement",facts(e),None,true).ok().map(|r|r.id().to_owned());
     return(Reply::Error{code:"dependency_error".parse().unwrap(),uncertain:true},report);
    }
    let mut state=state.lock().expect("mailbox state");
    let Some(entry)=state.entries.remove(mailbox_id)else{return(error("not_found"),None);};
    entry.changed.notify_waiters();state.changed(entry.set_id);
   }else if let Err(e)=route.close().await{
    let report=context.error("control_transport_failed","Mailbox exposure retirement incomplete",facts(&e),None,true).ok().map(|r|r.id().to_owned());
    return(Reply::Error{code:"dependency_error".parse().unwrap(),uncertain:true},report);
   }
   (Reply::Accepted,None)
  },
  _=>(dispatch(&state,request.command.clone(),owner),None),
 }
}

async fn connection(stream:UnixStream,state:Shared,owner:bool,consumer:PathBuf)->io::Result<()>{
 let mut reader=BufReader::new(stream);let mut bytes=vec![];
 tokio::time::timeout(std::time::Duration::from_secs(5),(&mut reader).take(MAX_FRAME as u64+1).read_until(b'\n',&mut bytes)).await??;
 if bytes.last()!=Some(&b'\n')||bytes.len()>MAX_FRAME{return Err(io::Error::new(io::ErrorKind::InvalidData,"invalid mailbox frame"));}
 // Payloads may contain steering text. Shape errors must not echo them.
 let request:Request=protocol::codec::decode_detailed(&bytes,MAX_FRAME).map_err(|error|
  io::Error::new(io::ErrorKind::InvalidData,format!("Invalid mailbox request: {}",error.location())))?;
 let(reply,mut report_id)=if cancellable_poll(&request.command) {
  // Dropping execute is safe ONLY for this explicit read-only allowlist.
  // Mutations below always complete after acceptance, even if delivery is lost.
  tokio::select!{
   result=execute(state,&request,owner,&consumer)=>result,
   disconnected=observer_disconnect(reader.get_ref())=>{
    request_transport_error(&request,owner,"observer_wait",disconnected.as_ref().err())?;
    return Ok(());
   },
  }
 }else{execute(state,&request,owner,&consumer).await};
 if let Reply::Error{code,uncertain}=&reply{
  if report_id.is_none(){
   let context=mrc_reporting::Reporter::new("mrc-mailbox",env!("CARGO_PKG_VERSION")).context(Some(request.trace_id),Some(request.request_id.to_string()),Some(command_info(&request.command).0.into()));
   report_id=context.error(code.as_str(),"Mailbox request rejected",serde_json::json!({"mailbox_id":request.command.mailbox(),"set_id":request.command.set(),"instance_id":request.command.instance(),"owner_connection":owner,"body_excluded":"Mailbox payload is owned by its consumer"}).as_object().expect("facts").clone(),Some(protocol::message::ErrorOutcome::Failed),*uncertain).ok().map(|r|r.id().to_owned());
  }
 }
 let response=Response{protocol:Protocol::MrcMailbox,version:VERSION,request_id:request.request_id,trace_id:request.trace_id,report_id,reply};
 let mut bytes=protocol::codec::encode(&response,MAX_FRAME).map_err(io::Error::other)?;bytes.push(b'\n');
 // A disconnect can race completion of a read-only wait. Classify delivery
 // failure here while correlation is available; never globally swallow EPIPE.
 match tokio::time::timeout(std::time::Duration::from_secs(5),reader.get_mut().write_all(&bytes)).await {
  Ok(Ok(()))=>Ok(()),
  Ok(Err(error))=>request_transport_error(&request,owner,"reply_delivery",Some(&error)),
  Err(error)=>request_transport_error(&request,owner,"reply_delivery",Some(&io::Error::new(io::ErrorKind::TimedOut,error))),
 }
}

struct SocketFile{path:PathBuf,device:u64,inode:u64}
impl SocketFile {
 fn capture(path:&Path)->io::Result<Self>{use std::os::unix::fs::MetadataExt;let metadata=std::fs::symlink_metadata(path)?;Ok(Self{path:path.into(),device:metadata.dev(),inode:metadata.ino()})}
 fn remove(&self)->io::Result<()>{
  use std::os::unix::fs::MetadataExt;
  match std::fs::symlink_metadata(&self.path){
   Ok(m) if m.dev()==self.device&&m.ino()==self.inode=>std::fs::remove_file(&self.path),
   Ok(_)=>Err(io::Error::other("mailbox socket replaced; not removed")),
   Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(()),Err(e)=>Err(e),
  }
 }
}
impl Drop for SocketFile{fn drop(&mut self){if let Err(e)=self.remove(){report("service_cleanup_failed",&e);}}}
pub struct Service {owner:UnixListener,consumer:UnixListener,socket:PathBuf,consumer_socket:PathBuf,owner_file:SocketFile,consumer_file:SocketFile}
#[cfg(test)] #[path="reclamation_tests.rs"] mod reclamation_tests;
#[cfg(test)] #[path="disconnect_tests.rs"] mod disconnect_tests;
#[cfg(test)] mod tests {
 use super::*;
 #[test] fn attached_consumer_description_is_exact_immutable_and_independent() {
  let state=Shared::default();
  let id="12345678-1234-4234-8234-123456789abc".parse().unwrap();
  let other="22345678-1234-4234-8234-123456789abc".parse().unwrap();
  let description=LiveDescription{response:None,max_response_bytes:None,component:"unfamiliar-owner".into(),interface:"widget".into(),version:1,
   schema:serde_json::json!({"oneOf":[{"type":"object","x-mrc-command":true,"x-mrc-outcome":"receipt_only","description":"Set widget size",
    "properties":{"type":{"const":"resize"},"size":{"type":"integer"}},"required":["type","size"],"additionalProperties":false}]})};
  let Reply::Created{mailbox_id,..}=dispatch(&state,Command::Create{instance_id:id,component:"runtime".into(),set_id:None},true)else{panic!("allocation")};
  assert!(matches!(dispatch(&state,Command::Describe{mailbox_id,instance_id:id},true),Reply::Description{description:None,..}));
  assert!(matches!(dispatch(&state,Command::PublishDescription{mailbox_id,instance_id:other,description:description.clone()},false),Reply::Error{..}));
  assert!(matches!(dispatch(&state,Command::PublishDescription{mailbox_id,instance_id:id,description:description.clone()},false),Reply::Accepted));
  match dispatch(&state,Command::Describe{mailbox_id,instance_id:id},true) {
   Reply::Description{instance_id,component,description:Some(actual),..}=>{assert_eq!(instance_id,id);assert_eq!(component,"unfamiliar-owner");assert_eq!(actual,description);},
   other=>panic!("{other:?}"),
  }
  assert!(matches!(dispatch(&state,Command::Describe{mailbox_id,instance_id:id},false),Reply::Error{..}));
  assert!(matches!(dispatch(&state,Command::PublishDescription{mailbox_id,instance_id:id,description},false),Reply::Error{..}));
  assert!(matches!(dispatch(&state,Command::Close{mailbox_id,instance_id:id},false),Reply::Accepted));
  assert!(matches!(dispatch(&state,Command::Submit{mailbox_id,interface:"widget".into(),version:1,instance_id:id,submission_id:other,command:serde_json::json!({"type":"resize","size":5})},true),Reply::Error{..}));
 }

 #[test] fn only_requester_can_release_a_terminal_reply(){
  let state=Shared::default();
  let id="12345678-1234-4234-8234-123456789abc".parse().unwrap();
  let submission_id="22345678-1234-4234-8234-123456789abc".parse().unwrap();
  let d=mrc_wire_entry::wizard_live::description();
  let Reply::Created{mailbox_id,..}=dispatch(&state,Command::Create{instance_id:id,component:"wizard".into(),set_id:None},true)else{panic!("allocation")};
  assert!(matches!(dispatch(&state,Command::PublishDescription{mailbox_id,instance_id:id,description:d.clone()},false),Reply::Accepted));
  assert!(matches!(dispatch(&state,Command::Submit{mailbox_id,instance_id:id,submission_id,interface:d.interface.clone(),version:d.version,command:serde_json::json!({"type":"cancel"})},true),Reply::Accepted));
  let correlation=LiveCorrelation{mailbox_id,instance_id:id,submission_id,interface:d.interface,version:d.version,operation:"cancel".into()};
  assert!(matches!(dispatch(&state,Command::ReleaseSubmission{correlation:correlation.clone()},true),Reply::Error{..}));
  assert!(matches!(dispatch(&state,Command::Respond{correlation:correlation.clone(),outcome:LiveOutcome::Result{value:serde_json::json!({"type":"cancellation_requested","active":false,"pending_removed":false})}},false),Reply::Accepted));
  assert!(matches!(dispatch(&state,Command::ReleaseSubmission{correlation:correlation.clone()},false),Reply::Error{..}));
  assert!(matches!(dispatch(&state,Command::Observe{correlation:correlation.clone(),wait_ms:0},true),Reply::Observation{observation} if observation.outcome.is_some()));
  assert!(matches!(dispatch(&state,Command::ReleaseSubmission{correlation:correlation.clone()},true),Reply::Accepted));
  assert!(matches!(dispatch(&state,Command::Observe{correlation,wait_ms:0},true),Reply::Error{code,..} if code.as_str()=="not_found"));
 }

 #[tokio::test] async fn retirement_failure_stays_uncertain_and_cannot_reopen(){
  let mut route=Route{closed:true,cleanup_error:Some(Arc::new(io::Error::from_raw_os_error(libc::EACCES))),..Default::default()};
  assert!(route.close().await.is_err());assert!(route.close().await.is_err());
  let context=mrc_reporting::Reporter::new("mrc-mailbox",env!("CARGO_PKG_VERSION")).context(None,None,None);
  let connection=Connection{ssh_binary:"/unused/ssh".into(),destination:"unused".into(),config_file:"/unused/config".into()};
  assert!(route.ensure(&connection,Path::new("/unused/socket"),context).await.is_err());
 }
}
impl Service {
 pub fn bind(socket:&Path,consumer_socket:&Path)->io::Result<Self>{
  use protocol::validation::Validate;
  let check=Response{protocol:Protocol::MrcMailbox,version:VERSION,request_id:mrc_reporting::fresh_id().parse().unwrap(),trace_id:mrc_reporting::fresh_id().parse().unwrap(),report_id:None,reply:Reply::Ready{socket_path:socket.to_string_lossy().into_owned(),consumer_socket:consumer_socket.to_string_lossy().into_owned()}};
  check.validate().map_err(io::Error::other)?;
  // Never remove an existing endpoint or replace another process's listener.
  let owner=UnixListener::bind(socket)?;let owner_file=SocketFile::capture(socket)?;std::fs::set_permissions(socket,std::fs::Permissions::from_mode(0o600))?;
  let consumer=UnixListener::bind(consumer_socket)?;let consumer_file=SocketFile::capture(consumer_socket)?;
  std::fs::set_permissions(consumer_socket,std::fs::Permissions::from_mode(0o600))?;
  Ok(Self{owner,consumer,socket:socket.to_owned(),consumer_socket:consumer_socket.to_owned(),owner_file,consumer_file})
 }
 pub fn ready(&self)->Reply{Reply::Ready{socket_path:self.socket.to_string_lossy().into_owned(),consumer_socket:self.consumer_socket.to_string_lossy().into_owned()}}
 pub async fn serve(self,stop:CancellationToken)->io::Result<()>{
  let state=Shared::default();let mut clients=JoinSet::new();
  let result:io::Result<()>=async{loop{tokio::select!{
   _=stop.cancelled()=>break,
   Some(result)=clients.join_next(),if !clients.is_empty()=>{match result{Ok(Err(e))=>report("control_transport_failed",&e),Err(e)=>report("control_task_failed",&io::Error::other(e)),_=>{}}},
   accepted=self.owner.accept(),if clients.len()<128=>{let(stream,_)=accepted?;let state=state.clone();let path=self.consumer_socket.clone();clients.spawn(connection(stream,state,true,path));},
   accepted=self.consumer.accept(),if clients.len()<128=>{let(stream,_)=accepted?;let state=state.clone();let path=self.consumer_socket.clone();clients.spawn(connection(stream,state,false,path));},
  }}Ok(())}.await;
  // Finish accepted requests, including allocation after observer disconnect.
  while let Some(joined)=clients.join_next().await{match joined{Ok(Err(e))=>report("control_transport_failed",&e),Err(e)=>report("control_task_failed",&io::Error::other(e)),_=>{}}}
  let routes:Vec<_>={let mut state=state.lock().expect("mailbox state");state.entries.values_mut().map(|e|{e.queue.closed=true;e.route.clone()}).collect()};
  let mut retiring=JoinSet::new();for route in routes{retiring.spawn(async move{route.lock().await.close().await});}
  let mut retirement=Ok(());
  while let Some(result)=retiring.join_next().await{match result{Ok(Ok(()))=>{},Ok(Err(e))=>retirement=Err(e),Err(e)=>retirement=Err(io::Error::other(e))}}
  let mut cleanup=Ok(());for socket in [&self.owner_file,&self.consumer_file]{if let Err(e)=socket.remove(){report("service_cleanup_failed",&e);cleanup=Err(e);}}
  result.and(retirement).and(cleanup)
 }
}
