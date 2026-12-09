//! Presence-owned registrations and frozen admission snapshots.
use mrc_wire_host::queue::QueuedSubmission;
use mrc_wire_host::host::*;
use protocol::{validation::Validate, TraceId};
use std::{collections::{BTreeMap,BTreeSet,VecDeque}, io, os::{fd::AsRawFd, unix::fs::OpenOptionsExt}, path::Path, sync::{Arc,Mutex}};
use tokio::{io::{AsyncBufReadExt,AsyncReadExt,AsyncWriteExt,BufReader}, net::UnixStream, task::JoinSet};
#[cfg(test)] use std::os::unix::fs::PermissionsExt;
#[cfg(test)] use tokio::net::UnixListener;
use tokio_util::sync::CancellationToken;
use crate::control::Mailbox;
use mrc_wire_provider::control::RuntimeControl;
mod queue;
#[cfg(not(test))]
mod queue_client;
#[cfg(not(test))]
use queue_client::Client as Queue;
#[cfg(test)]
use mrc_queue::submissions::Store as Queue;
mod units;
mod socket;
#[cfg(test)] mod unit_tests;
#[cfg(test)] mod discovery_tests;
use crate::scheduling::storage::Store as UnitStore;
use queue::{advance_queues,queue_error,queue_status};
#[cfg(test)]
mod queue_tests;
const MAX_COMPLETED:usize=1024;
// Reserve room for 256 owner connections plus 128 ordinary control RPCs.
const MAX_CONNECTIONS:usize=384;
struct Activity {execution:ExecutionInfo,unit:Option<TraceId>,stop_diagnostics:Option<mrc_output::Publisher>,stop_control:Option<TraceId>,queued:bool,queue_id:Option<String>,abandon_previous:Option<(TraceId,QueuedSubmission)>,info:ActivityInfo,output_targets:Vec<protocol::output::Target>,cancel:CancellationToken,mailbox:Option<Mailbox>}
struct State {mailboxes:mrc_mailbox::client::Process,units:UnitStore,registrations:crate::registrations::Registrations,activities:BTreeMap<String,Activity>,workers:JoinSet<()>,completed:VecDeque<String>,max_active:usize,queue:Option<Queue>,queue_enabled:BTreeMap<String,String>,queue_auto:BTreeSet<String>,queue_faults:BTreeMap<String,String>,shutting_down:bool}
type Shared=Arc<Mutex<State>>;
fn report_io(code:&str,error:&io::Error){
 let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(None,None,None);
 let _=context.error(code,"Host boundary failed",mrc_reporting::io_facts(error),None,false);
}
fn error(code:&str)->Reply {Reply::Error{code:code.parse().expect("Wire code"),uncertain:false}}
// Request-local report links; never shared between concurrent connections.
struct RequestReports {
 context:mrc_reporting::Context,
 facts:serde_json::Map<String,serde_json::Value>,
 causes:std::cell::RefCell<Vec<String>>,
}
impl RequestReports {
 fn new(request:&Request)->Self {
  let command=serde_json::to_value(&request.command).expect("Host command");
  let operation=command["operation"].as_str().expect("Host operation").to_owned();
  let mut facts=serde_json::Map::new();
  facts.insert("operation".into(),serde_json::json!(&operation));
  for key in ["invocation_id","unit_id","mailbox_id","instance_id","set_id","submission_id","session_id"] {
   if let Some(value)=command.get(key){facts.insert(key.into(),value.clone());}
  }
  Self{facts,context:mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(request.trace_id),Some(request.request_id.to_string()),Some(operation)),causes:Default::default()}
 }
}
/// Pure composition only touches declared common envelope fields.
pub fn compose(payload:serde_json::Value,trace:TraceId,targets:Vec<protocol::output::Target>)->Result<serde_json::Value,&'static str> {
 let mut request:protocol::component::Request<serde_json::Value,serde_json::Value>=serde_json::from_value(payload).map_err(|_|"input_invalid")?;
 request.validate().map_err(|_|"input_invalid")?;
 if request.trace_id!=trace||!request.input.is_object()||!request.config.is_object()||!request.output_targets.is_empty()||request.mailbox.is_some(){return Err("input_invalid");}
 protocol::output::validate_targets(&targets).map_err(|_|"response_limit")?;
 request.output_targets=targets;request.result_delivery=protocol::output::ResultDelivery::Targets;
 serde_json::to_value(request).map_err(|_|"input_invalid")
}
/// A slow reply may race a new run. Revoke only the unit that still owns
/// this exact, failed control mailbox.
fn retire_lost_control(state:&mut State,shared:&Shared,mailbox:&Mailbox)->io::Result<()> {
 let owner=state.activities.values().find(|a|matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)
  && a.mailbox.as_ref().is_some_and(|m|m.mailbox_id==mailbox.mailbox_id));
 let Some((id,session,unit))=owner.and_then(|a|Some((a.info.invocation_id,a.info.session_id.clone()?,a.unit?))) else{return Ok(());};
 if state.units.active(&session)!=Some(unit){return Ok(());}
 units::retire_failed(state,&session,unit)?;
 let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(id),None,Some("live_control".into()));
 let _=context.error("control_transport_failed","Released unit after losing its live control mailbox",
  serde_json::json!({"unit_id":unit,"session_id":session,"mailbox_id":mailbox.mailbox_id}).as_object().unwrap().clone(),None,false);
 units::advance(state,shared);
 Ok(())
}
fn dispatch_reported(shared:&Shared,request:Request,reports:&RequestReports)->Reply {
 let trace=request.trace_id;
 match &request.command {
  Command::LiveSources{session_id}=>{
   let state=shared.lock().expect("state");
   let sources=state.activities.values().filter(|a|a.info.session_id.as_ref()==Some(session_id)
    &&matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling))
    .filter_map(|a|a.mailbox.as_ref().map(|m|LiveSource{set_id:m.set_id,invocation_id:a.info.invocation_id})).collect::<Vec<_>>();
   return if sources.len()>64{error("response_limit")}else{Reply::LiveSources{session_id:session_id.clone(),sources}};
  },
  Command::LiveDiscover{set_id,after,wait_ms}=>{
   let mailbox=shared.lock().expect("state").activities.values().filter_map(|a|a.mailbox.as_ref()).find(|m|m.set_id==*set_id).cloned();
   return match mailbox{Some(m)=>m.discover(after.clone(),*wait_ms).map(|snapshot|Reply::LiveDiscovery{snapshot}).unwrap_or_else(|e|e),None=>error("not_found")};
  },
  Command::LiveSubmit{mailbox_id,set_id,instance_id,submission_id,interface,version,command}=>{
   let mailbox=shared.lock().expect("state").activities.values().filter(|a|matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)).filter_map(|a|a.mailbox.as_ref()).find(|m|m.set_id==*set_id).cloned();
   return match mailbox{Some(m)=>{
    let reply=m.submit_member(*mailbox_id,*instance_id,*submission_id,interface.clone(),*version,command.clone());
    if let Err(Reply::Error{code,..})=&reply && code.as_str()=="dependency_error" && m.is_open().is_err() {
     let mut state=shared.lock().expect("state");
     if let Err(e)=retire_lost_control(&mut state,shared,&m){return units::failure(e);}
    }
    reply.map(|_|Reply::Accepted{}).unwrap_or_else(|error|error)
   },None=>error("not_found")};
  },
  Command::LiveObserve{set_id,correlation,wait_ms}=>{
   let mailbox={let state=shared.lock().expect("state");match set_id {
    Some(id)=>state.activities.values().filter_map(|a|a.mailbox.as_ref()).find(|m|m.set_id==*id).cloned(),
    None=>state.activities.get(&correlation.instance_id.to_string()).and_then(|a|a.mailbox.clone()),
   }};
   return match mailbox{Some(m)=>m.observe(correlation.clone(),*wait_ms),None=>error("not_found")};
  },
  Command::LiveReleaseSubmission{set_id,correlation}=>{
   let mailbox={let state=shared.lock().expect("state");match set_id {
    Some(id)=>state.activities.values().filter_map(|a|a.mailbox.as_ref()).find(|m|m.set_id==*id).cloned(),
    None=>state.activities.get(&correlation.instance_id.to_string()).and_then(|a|a.mailbox.clone()),
   }};
   return match mailbox{Some(m)=>m.release_submission(correlation.clone()),None=>error("not_found")};
  },
  Command::MailboxSubmit{mailbox_id,invocation_id,submission_id,interface,version,command}=>{
   if shared.lock().expect("state").activities.get(&invocation_id.to_string()).is_some_and(|a|!matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)){return error("session_failed");}
   let mailbox=shared.lock().expect("state").activities.get(&invocation_id.to_string()).and_then(|a|a.mailbox.clone());
   return match mailbox{None=>error("not_found"),Some(m) if m.mailbox_id==*mailbox_id=>m.push(*submission_id,interface.clone(),*version,command.clone()).map(|_|Reply::Accepted{}).unwrap_or_else(|r|r),Some(_)=>error("not_found")};
  },
  Command::MailboxDescribe{invocation_id}=>{
   let mailbox=shared.lock().expect("state").activities.get(&invocation_id.to_string()).and_then(|a|a.mailbox.clone());
   return mailbox.map(|m|m.describe()).unwrap_or_else(||error("not_found"));
  },
  Command::MailboxInspect{invocation_id}=>{
   let mailbox=shared.lock().expect("state").activities.get(&invocation_id.to_string()).and_then(|a|a.mailbox.clone());
   return mailbox.map(|m|m.reply()).unwrap_or_else(||error("not_found"));
  },
  Command::ListMailboxes{session_id}=>{
   let mailboxes={let state=shared.lock().expect("state");
    if !state.units.session_open(session_id){return error("not_found");}
    state.activities.values().filter(|a|a.info.session_id.as_ref()==Some(session_id))
     .filter_map(|a|a.mailbox.clone().map(|m|(a.info.invocation_id,m))).collect::<Vec<_>>()};
   let mut invocation_ids=vec![];
   for (id,m) in mailboxes{match m.is_open(){Ok(true)=>invocation_ids.push(id),Ok(false)=>{},Err(reply)=>return reply}}
   return Reply::Mailboxes{invocation_ids};
  },
  Command::SessionExecution{session_id}=>{
   let (mut reply,mailbox)={let state=shared.lock().expect("state");
    if !state.units.session_open(session_id){return error("not_found");}
    let reply=units::execution_view(&state,session_id.clone());
    let mailbox=match &reply{Reply::SessionExecution{control_target:Some(id),..}=>state.activities[&id.to_string()].mailbox.clone(),_=>None};
    (reply,mailbox)};
   if let Some(mailbox)=mailbox{match mailbox.is_open(){
    Ok(true)=>{},Ok(false)=>if let Reply::SessionExecution{control_target,..}=&mut reply{*control_target=None;},Err(_)=>{
     let mut state=shared.lock().expect("state");
     if let Err(e)=retire_lost_control(&mut state,shared,&mailbox){return units::failure(e);}
     return units::execution_view(&state,session_id.clone());
    },
   }}
   return reply;
  },_=>{},
 }
 let mut state=shared.lock().expect("state");
 while let Some(result)=state.workers.try_join_next(){if let Err(error)=result{report_io("activity_worker_failed",&io::Error::other(error));}}
 let session=match &request.command {
  Command::Submit{session_id,..}|Command::List{session_id,..}=>session_id.as_deref(),
  Command::SubmitUnit{session_id,..}|Command::SubmitChild{session_id,..}|Command::UnitStatus{session_id}|Command::SessionExecution{session_id}|Command::ResolveInterruption{session_id,..}|Command::CloseSession{session_id}|Command::ListMailboxes{session_id}|Command::QueueStart{session_id,..}|Command::QueueResume{session_id,..}|Command::QueueAbandon{session_id,..}=>Some(session_id.as_str()),
  Command::Register{registration:Registration{scope:Scope::Session{session_id},..},..}=>Some(session_id.as_str()),
  _=>None,
 };
 if session.is_some_and(|id|!state.units.session_open(id)){return error("not_found");}
 let collection=match &request.command {
  Command::QueueAutostart{queue_id,..}|Command::QueueStart{queue_id,..}|Command::QueueStop{queue_id,..}|Command::QueueStatus{queue_id,..}=>Some(queue_id.as_str()),
  Command::QueueAppend{submission}|Command::QueueResume{submission,..}=>Some(submission.queue_id.as_str()),
  Command::QueueAbandon{restorable,..}=>Some(restorable.queue_id.as_str()),_=>None,
 };
 if let Some(id)=collection {
  let Some(queue)=state.queue.as_ref() else{return error("queue_unconfigured");};
  if let Err(e)=queue.require_queue(id){if e.kind()==io::ErrorKind::NotFound{return error("not_found");}let id=id.to_owned();return queue_error(&mut state,&id,e,Some(reports));}
 }
 match request.command {
 Command::OpenSession{}=>match state.units.open_session(){Ok(session_id)=>Reply::SessionOpened{session_id},Err(e)=>units::failure(e)},
 Command::CloseSession{session_id}=>{
  if state.units.units().values().any(|u|u.session_id==session_id)||state.units.interruption(&session_id).is_some()||!queue::live_session(&state,&session_id).is_empty(){return error("conflict");}
  match state.units.close_session(&session_id){Ok(())=>Reply::SessionClosed{session_id},Err(e)=>units::failure(e)}
 },
 Command::QueueData{command}=>queue::submission_command(&mut state,command,reports),
 Command::AcquirePresence{}=>state.registrations.acquire(),
 Command::ReleasePresence{presence_id}=>state.registrations.release(presence_id),
 Command::Register{presence_id,registration}=>state.registrations.register(presence_id,registration),
 Command::Unregister{reference}=>state.registrations.unregister(reference),
 Command::Registrations{}=>Reply::Registrations{registrations:state.registrations.list()},
 Command::Submit{invocation,session_id,mailbox,required_registrations}=>{
  if !state.registrations.satisfies(&required_registrations,trace,session_id.as_deref()){return error("registration_missing");}
  admit(&mut state,shared,trace,invocation,session_id,mailbox,false)
 },
 Command::SubmitUnit{invocation,session_id}=>units::admit(&mut state,shared,trace,invocation,Some(session_id),false,true),
 Command::SubmitChild{invocation,session_id,unit_id,mailbox,required_registrations}=>{
  if !state.registrations.satisfies(&required_registrations,trace,Some(&session_id)){return error("registration_missing");}
  units::child(&mut state,shared,trace,invocation,session_id,mailbox,unit_id,false)
 },
 Command::UnitStatus{session_id}=>units::status(&state,session_id),
 Command::SessionExecution{session_id}=>units::execution_view(&state,session_id),
 // Kept on the existing wire version. This Host never creates an interruption
 // that requires operator acknowledgement.
 Command::ResolveInterruption{..}=>error("not_found"),
 Command::QueueAppend{submission}=>{
  let queue_id=submission.queue_id.clone();
  if state.activities.contains_key(&trace.to_string()){return error("conflict");}
  let Some(queue)=state.queue.as_mut() else{return error("queue_unconfigured");};
  if let Err(e)=queue.append(trace,&submission){return queue_error(&mut state,&queue_id,e,Some(reports));}
  queue_status(&mut state,queue_id,Some(reports))
 },
 Command::QueueAutostart{queue_id,on}=>{
  if state.queue.is_none(){return error("queue_unconfigured");}
  if on {
   if state.queue_auto.len()>=1024{return error("response_limit");}
   state.queue_auto.insert(queue_id.clone());
   if state.activities.values().any(|a|a.queued && a.stop_control.is_none() && a.queue_id.as_deref()==Some(queue_id.as_str()) && a.info.state!=ActivityState::Exited) && !state.queue_faults.contains_key(&queue_id){if let Some(session)=queue::drain_session(&state,&queue_id){state.queue_enabled.insert(queue_id.clone(),session);}}
  }else{state.queue_auto.remove(&queue_id);state.queue_enabled.remove(&queue_id);}
  queue_status(&mut state,queue_id,Some(reports))
 },
 Command::QueueResume{session_id,previous,submission}=>queue::resume_queue(&mut state,shared,session_id,previous,submission,Some(reports)),
 Command::QueueAbandon{session_id,previous,acknowledgement,restorable}=>queue::abandon_queue(&mut state,shared,trace,session_id,previous,acknowledgement,restorable,Some(reports)),
 Command::QueueStatus{queue_id,after_number,limit}=>queue::queue_status_page(&mut state,queue_id,after_number,limit,Some(reports)),
 Command::QueueStop{queue_id,command}=>{
  let reply=queue::stop_queue(&mut state,shared,queue_id,command,Some(reports));
  units::advance(&mut state,shared);
  reply
 },
 Command::QueueStart{queue_id,session_id}=>{
  if state.queue_enabled.len()+state.queue_faults.len()>=1024{return error("response_limit");}
  let Some(queue)=state.queue.as_mut() else{return error("queue_unconfigured");};
  match queue.snapshot(&queue_id){
   Err(e)=>return queue_error(&mut state,&queue_id,e,Some(reports)),
   Ok(snapshot) if !snapshot.unresolved.is_empty()=>return error("conflict"),_=>{}
  }
  state.queue_faults.remove(&queue_id);
  if let Err(e)=units::start_drain(&mut state,shared,&queue_id,&session_id){return units::failure(e);}
  queue_status(&mut state,queue_id,Some(reports))
 },
 Command::Inspect{invocation_id}=>state.activities.get(&invocation_id.to_string()).map(|a|Reply::Activity{activity:a.info.clone(),execution:a.execution.clone(),output_targets:a.output_targets.clone(),queued:a.queued}).unwrap_or_else(||{
    let receipt=match state.units.admission(invocation_id){Ok(receipt)=>receipt,Err(e)=>return units::failure(e)};
    if let Some((session,_))=receipt{Reply::Activity{
      activity:ActivityInfo{invocation_id,session_id:Some(session.clone()),state:ActivityState::Exited,result:None,mailbox_retirement:None,live_source:None},
      execution:ExecutionInfo{unit_id:Some(invocation_id),coordinator:false,order:0},output_targets:vec![],queued:false,
    }}else{error("not_found")}
  }),
 Command::List{session_id,after_id,limit}=>{
  let mut all:Vec<_>=state.activities.values().filter(|a|session_id.as_ref().is_none_or(|g|a.info.session_id.as_ref()==Some(g))&&after_id.is_none_or(|id|a.info.invocation_id.to_string()>id.to_string())).map(|a|a.info.clone()).collect();
  let more=all.len()>limit;all.truncate(limit);let next_after=if more{all.last().map(|a|a.invocation_id)}else{None};Reply::Activities{activities:all,next_after}
 },
 Command::Status{}=>Reply::Status{active:state.activities.values().filter(|a|matches!(a.info.state,ActivityState::Running|ActivityState::Cancelling)).map(|a|a.info.invocation_id).collect()},
 Command::Cancel{invocation_id}=>match state.activities.get_mut(&invocation_id.to_string()){Some(a)=>{if matches!(a.info.state,ActivityState::Waiting|ActivityState::Interrupted){return error("conflict");}let requested=a.info.state!=ActivityState::Exited;if requested{a.info.state=ActivityState::Cancelling;a.cancel.cancel();}Reply::CancelRequested{invocation_id,requested}},None=>error("not_found")},
 Command::LiveSources{..}|Command::LiveDiscover{..}|Command::LiveSubmit{..}|Command::LiveObserve{..}|Command::LiveReleaseSubmission{..}|Command::MailboxDescribe{..}|Command::ListMailboxes{..}|Command::MailboxSubmit{..}|Command::MailboxInspect{..}=>unreachable!("mailbox exchange dispatched outside Host state"),
 }
}
/// The single admission path. Caller holds Host state; queue extraction and
/// settlement are serialized here, not by a client-side active-run check.
fn admit(state:&mut State,shared:&Shared,trace:TraceId,invocation:Invocation,session_id:Option<String>,mailbox:bool,queued:bool)->Reply {
 if queued {
  let session=session_id.expect("queued session");
  let Some(unit)=state.units.active(&session) else{return error("conflict");};
  units::child(state,shared,trace,invocation,session,mailbox,unit,true)
 } else { units::admit(state,shared,trace,invocation,session_id,mailbox,false) }
}
fn start_execution(state:&mut State,shared:&Shared,trace:TraceId,mut invocation:Invocation,session_id:Option<String>,mailbox:bool,queued:bool,unit:Option<TraceId>,targets:Vec<protocol::output::Target>)->Reply {
  let key=trace.to_string();
  if state.activities.contains_key(&key){error("conflict")}
  else if unit.is_none()&&!units::capacity(state){error("response_limit")}
  else {
    let cancel=CancellationToken::new();
    let order=state.activities.values().map(|a|a.execution.order).max().unwrap_or(0).checked_add(1).expect("Host dispatch order overflow");
    let coordinator=unit==Some(trace)&&state.units.units().get(&trace).is_some_and(|u|matches!(&u.work,crate::scheduling::storage::Work::Invocation{children:true,..}));
    let execution=ExecutionInfo{unit_id:unit,coordinator,order};
    let queue_id=if queued {unit.and_then(|id|state.units.units().get(&id)).and_then(|u|match &u.work {crate::scheduling::storage::Work::QueueDrain{queue_id}=>Some(queue_id.clone()),_=>None})}else{None};
    let mailbox_client=state.mailboxes.owner.clone();
    let consumer_socket=state.mailboxes.consumer.display().to_string();
    let activity=Activity{execution,unit,queue_id,stop_diagnostics:None,stop_control:None,queued,abandon_previous:None,info:ActivityInfo{invocation_id:trace,session_id:session_id.clone(),state:ActivityState::Running,result:None,mailbox_retirement:None,live_source:None},output_targets:targets,cancel:cancel.clone(),mailbox:None};
    state.activities.insert(key.clone(),activity);
    let shared=shared.clone();
    state.workers.spawn(async move {
     let mut mailbox_for_close=None;
     let prepared=if mailbox {
      match tokio::task::spawn_blocking(move||Mailbox::allocate(mailbox_client,trace)).await {
       Ok(Ok(m))=>{
        invocation.payload["mailbox"]=serde_json::to_value(protocol::interfaces::mailbox::Binding{
         socket_path:consumer_socket,invocation_id:trace,mailbox_id:m.mailbox_id,session_id:session_id.clone(),
        }).expect("mailbox binding");
        mailbox_for_close=Some(m.clone());
        let mut state=shared.lock().expect("state");let a=state.activities.get_mut(&key).expect("admitted activity");
        a.info.live_source=Some(LiveSource{set_id:m.set_id,invocation_id:trace});a.mailbox=Some(m);Ok(())
       },
       Ok(Err(Reply::Error{code,uncertain}))=>Err((code,uncertain)),
       Ok(Err(_))=>Err(("input_invalid".parse().unwrap(),true)),
       Err(error)=>{report_io("activity_worker_failed",&io::Error::other(error));Err(("dependency_error".parse().unwrap(),true))},
      }
     }else{Ok(())};
     let mut stopped=false;
     let result=match prepared {
      Ok(())=>crate::process::invoke_tracked(invocation,cancel,&mut stopped).await,
      Err((code,uncertain))=>ExitStatus{exit_code:Some(1),signal:None,cancellation_requested:cancel.is_cancelled(),uncertain,code:Some(code)},
     };
     let uncertain=result.uncertain;
     {
      let mut state=shared.lock().expect("state");
      let activity=state.activities.get_mut(&key).expect("owned execution");
      activity.info.state=ActivityState::Exited;
      activity.info.result=Some(result);
      activity.info.mailbox_retirement=mailbox_for_close.as_ref().map(|_|MailboxRetirement::Pending);
      // A revoked worker can finish after a replacement is running. Keep its
      // exit/cleanup record, but never let it alter the current drain or lane.
      let owns_unit=unit.is_none() || session_id.as_deref().is_some_and(|s|state.units.active(s)==unit);
      if owns_unit {
       if uncertain {if let Some(session)=state.activities.get(&key).and_then(|a|a.queue_id.clone()){
        state.queue_auto.remove(&session);
        if state.queue_enabled.remove(&session).is_some(){state.queue_faults.insert(session,"activity settlement uncertain; drain stopped".into());}
       }}
       if !uncertain && state.activities.get(&key).is_some_and(|a|a.queued) {
        if let Some(session)=state.activities.get(&key).and_then(|a|a.queue_id.clone()) {
         let interrupted=state.activities.get(&key).and_then(|a|a.info.result.as_ref()).is_some_and(|r|r.cancellation_requested || r.signal.is_some());
         let failure=state.activities.get(&key).and_then(|a|a.info.result.as_ref())
             .filter(|r|!interrupted && (r.code.is_some() || r.exit_code!=Some(0)))
             .map(|r|format!("activity {trace} failed (exit {:?}, code {:?}); drain stopped",r.exit_code,r.code));
         if let Some(reason)=failure {
          state.queue_enabled.remove(&session);
          state.queue_auto.remove(&session);
          state.queue_faults.insert(session.clone(),reason);
         }
         let result=if interrupted {state.queue_enabled.remove(&session);state.queue_auto.remove(&session);state.queue.as_mut().expect("queue").interrupted(trace)}else{state.queue.as_mut().expect("queued activity store").settled(trace)};
         if let Err(e)=result {queue_error(&mut state,&session,e,None);}
        }
       }
       if let Some(((previous,restorable),session,confirmed))=state.activities.get(&key).and_then(|a|a.abandon_previous.clone().map(|p|(p.clone(),p.1.queue_id.clone())).map(|(previous,session)|(previous,session,a.info.result.as_ref().is_some_and(|r|!r.uncertain && !r.cancellation_requested && r.code.is_none() && r.exit_code==Some(0))))) {
        if confirmed {
         if let Err(e)=state.queue.as_mut().expect("recovery queue").abandon(previous,&restorable) {queue_error(&mut state,&session,e,None);} else {state.queue_faults.remove(&session);}
        } else {
         state.queue_faults.insert(session,"abandon acknowledgement failed or unconfirmed; original handoff retained".into());
        }
       }
       if let Some(a)=state.activities.get_mut(&key) {
        if a.stop_diagnostics.is_some(){queue::stop_event(a,if uncertain {QueueStopPhase::SettlementUnconfirmed}else{QueueStopPhase::Stopped});a.stop_diagnostics.take();}
       }
       let direct_stopped=stopped && !queued && unit==Some(trace) && !coordinator;
       units::settled(&mut state,trace,!uncertain || direct_stopped);
      } else {
       let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(trace),None,None);
       let _=context.error("session_failed","Execution finished after its unit lost live ownership",serde_json::json!({"unit_id":unit}).as_object().unwrap().clone(),None,false);
      }
      advance_queues(&mut state,&shared);
      units::advance(&mut state,&shared);
     }
     // Mailbox cleanup is scoped to the exited activity's unique set. A slow
     // retirement receipt cannot keep the Goal occupied or redirect a reply.
     let retirement=if let Some(mailbox)=mailbox_for_close{Some(match tokio::task::spawn_blocking(move||mailbox.close()).await{
      Ok(Ok(()))=>MailboxRetirement::Retired,
      Ok(Err(Reply::Error{code,uncertain}))=>MailboxRetirement::Failed{code,uncertain},
      Ok(Err(_))=>MailboxRetirement::Failed{code:"input_invalid".parse().unwrap(),uncertain:true},
      Err(error)=>{report_io("activity_worker_failed",&io::Error::other(error));MailboxRetirement::Failed{code:"dependency_error".parse().unwrap(),uncertain:true}},
     })}else{None};
     let mut state=shared.lock().expect("state");
     state.activities.get_mut(&key).expect("retiring execution").info.mailbox_retirement=retirement;
     state.completed.push_back(key);
     while state.completed.len()>MAX_COMPLETED {
      let remove=state.completed.pop_front().expect("completed activity");if let Some(a)=state.activities.remove(&remove){if let Some(mailbox)=a.mailbox{state.workers.spawn(async move{
       let cleanup=mailbox.clone();
       match tokio::task::spawn_blocking(move||cleanup.remove()).await {
        Ok(Ok(()))=>{},Ok(Err(Reply::Error{code,uncertain}))=>mailbox.report_release_failure(code.as_str(),uncertain),
        Ok(Err(_))=>mailbox.report_release_failure("input_invalid",true),
        Err(error)=>{report_io("activity_worker_failed",&io::Error::other(error));mailbox.report_release_failure("dependency_error",true);},
       }
      });}}
     }
    });
    Reply::Submitted{invocation_id:trace}
  }
}
struct ConnectionPresence { state:Shared, id:TraceId }
impl Drop for ConnectionPresence {
 fn drop(&mut self) { self.state.lock().expect("state").registrations.release(self.id); }
}
async fn connection(stream:UnixStream,state:Shared)->io::Result<()> {
 let mut reader=BufReader::new(stream);let mut bytes=Vec::new();
 let count=tokio::time::timeout(std::time::Duration::from_secs(5),(&mut reader).take(MAX_REQUEST as u64+1).read_until(b'\n',&mut bytes)).await??;
 if count==0||count>MAX_REQUEST||bytes.last()!=Some(&b'\n'){return Err(io::Error::other("invalid host frame"));}
 let request:Request=protocol::codec::decode(&bytes,MAX_REQUEST).map_err(io::Error::other)?;
 let trace=request.trace_id;let request_id=request.request_id;
 let read_only_discovery=matches!(&request.command,Command::LiveDiscover{..});
 let dispatch_state=state.clone();
 let (reply,report_id)=tokio::task::spawn_blocking(move||->io::Result<_>{
 let reports=RequestReports::new(&request);
 let reply=dispatch_reported(&dispatch_state,request,&reports);
 let report_id=if let Reply::Error{code,uncertain}=&reply{
  let mut facts=reports.facts.clone();
  facts.insert("effects_uncertain".into(),serde_json::json!(uncertain));
  let mut header=reports.context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,code.as_str(),"Host control request could not complete",facts)?;
  let causes=reports.causes.borrow();if !causes.is_empty(){header.causes=Some(causes.clone());}
  Some(reports.context.emit(header)?.id().to_owned())
 }else{None};
 Ok((reply,report_id))
 }).await.map_err(io::Error::other)??;
 // Guard exists before writing the acknowledgement: failed writes, cancellation,
 // EOF, and protocol errors all withdraw the whole owner set.
 let presence = match &reply {
  Reply::Presence{presence_id} => Some(ConnectionPresence{state:state.clone(),id:*presence_id}),
  _ => None,
 };
 let response=Response{request_id,report_id,protocol:HostProtocol::MrcHost,version:VERSION,trace_id:trace,reply};
 let mut bytes=protocol::codec::encode(&response,MAX_RESPONSE).map_err(io::Error::other)?;bytes.push(b'\n');
 let acknowledgement=tokio::time::timeout(std::time::Duration::from_secs(5),reader.get_mut().write_all(&bytes)).await
  .unwrap_or_else(|_|Err(io::Error::new(io::ErrorKind::TimedOut,"Host acknowledgement write deadline expired")));
 if let Err(error)=acknowledgement {
  let mut facts=mrc_reporting::io_facts(&error);
  facts.insert("exchange_phase".into(),serde_json::json!("write_acknowledgement"));
  facts.insert("effects_uncertain".into(),serde_json::json!(!read_only_discovery));
  if read_only_discovery {facts.insert("read_only".into(),true.into());}
  facts.insert("reply_type".into(),serde_json::json!(serde_json::to_value(&response.reply).expect("reply")["type"]));
  match &response.reply {
   Reply::Submitted{invocation_id}=>{facts.insert("invocation_id".into(),serde_json::json!(invocation_id));},
   Reply::SessionOpened{session_id}=>{facts.insert("session_id".into(),serde_json::json!(session_id));},
   _=>{},
  }
  let context=mrc_reporting::Reporter::new("mrcd",env!("CARGO_PKG_VERSION")).context(Some(trace),Some(request_id.to_string()),None);
  let mut header=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"control_transport_failed","Host acknowledgement write failed",facts)?;
  header.related=response.report_id.clone().map(|id|vec![id]);
  let _=context.emit(header);
  return Ok(());
 }
 if presence.is_some() {
  // This connection carries presence only after its acknowledgement. No pings
  // or additional frames are needed; EOF/error (or unexpected data) ends it.
  let mut byte=[0];
  if reader.read(&mut byte).await? != 0 { return Err(io::Error::other("unexpected data on presence connection")); }
 }
 Ok(())
}
/// A bound listener and its process-lifetime ownership lock. Preparation is
/// separate so the entry owner can journal startup failures, not service errors.
pub struct PreparedService {mailboxes:mrc_mailbox::client::Process, socket:socket::Socket, lock:std::fs::File, max_active:usize, queue:Option<Queue>, units:UnitStore, units_lock:std::fs::File }
fn mailbox_process()->io::Result<mrc_mailbox::client::Process>{
 let binary=std::env::var_os("MRC_MAILBOX_BIN").unwrap_or_else(||"mrc-mailbox".into());
 mrc_mailbox::client::Process::start(Path::new(&binary))
}
pub fn prepare(socket:&Path,max_active:usize)->io::Result<PreparedService> {prepare_with_queue(socket,max_active,None)}
pub fn prepare_with_queue(socket:&Path,max_active:usize,queue_database:Option<&Path>)->io::Result<PreparedService> {
 prepare_with_mailbox(socket,max_active,queue_database,None)
}
pub fn prepare_with_mailbox(socket:&Path,max_active:usize,queue_database:Option<&Path>,mailbox_binary:Option<&Path>)->io::Result<PreparedService> {
 prepare_with_units(socket,max_active,queue_database,mailbox_binary,None)
}
pub fn prepare_with_units(socket:&Path,max_active:usize,queue_database:Option<&Path>,mailbox_binary:Option<&Path>,units_path:Option<&Path>)->io::Result<PreparedService> {
 let default=socket.with_extension("units.json");
 let units_path=units_path.unwrap_or(&default);
 if !units_path.is_absolute() || units_path==socket || units_path==socket.with_extension("lock") || Some(units_path)==queue_database{return Err(io::Error::other("invalid units path"));}
 if !(1..=64).contains(&max_active)||!socket.is_absolute()||queue_database.is_some_and(|p|p==socket||p==socket.with_extension("lock")){return Err(io::Error::other("invalid service configuration"));}
 let lock=std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(socket.with_extension("lock"))?;
 if unsafe{nix::libc::flock(lock.as_raw_fd(),nix::libc::LOCK_EX|nix::libc::LOCK_NB)}!=0{
  let error=io::Error::last_os_error();
  if error.kind()==io::ErrorKind::WouldBlock {
   return Err(io::Error::new(io::ErrorKind::AddrInUse,format!("Host socket {} is already owned by another process; use the running Host or stop it explicitly before restarting. Do not remove its lock or socket files",socket.display())));
  }
  return Err(error);
 }
 // Acquire the listener before opening stores or starting Mailbox.
 let socket_owner=socket::Socket::bind(socket)?;
 let units_lock_path=units_path.with_extension("units-lock");
 if units_lock_path==units_path || units_lock_path==socket || units_lock_path==socket.with_extension("lock") || queue_database==Some(&units_lock_path){return Err(io::Error::other("conflicting unit store lock path"));}
 let units_lock=std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).custom_flags(nix::libc::O_NOFOLLOW).open(units_lock_path)?;
 if unsafe{nix::libc::flock(units_lock.as_raw_fd(),nix::libc::LOCK_EX|nix::libc::LOCK_NB)}!=0{return Err(io::Error::last_os_error());}
 let queue=queue_database.map(Queue::open).transpose()?;
 let units=UnitStore::open(units_path)?;
 let mailboxes=match mailbox_binary{Some(binary)=>mrc_mailbox::client::Process::start(binary)?,None=>mailbox_process()?};
 Ok(PreparedService{mailboxes,socket:socket_owner,lock,max_active,queue,units,units_lock})
}
pub async fn serve(socket:&Path,max_active:usize)->io::Result<()> {
 serve_prepared(prepare(socket,max_active)?).await
}
pub async fn serve_prepared(prepared:PreparedService)->io::Result<()> {
 let PreparedService{mailboxes,mut socket,lock,max_active,queue,units,units_lock:_units_lock}=prepared;
 let state=Arc::new(Mutex::new(State{mailboxes,units,registrations:Default::default(),activities:BTreeMap::new(),workers:JoinSet::new(),completed:VecDeque::new(),max_active,queue,queue_enabled:BTreeMap::new(),queue_auto:BTreeSet::new(),queue_faults:BTreeMap::new(),shutting_down:false}));
 units::restore_activities(&mut state.lock().expect("state"));
 let mut clients=JoinSet::new();
 let service_result:io::Result<()>=async {
  let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
  loop{tokio::select!{
   stopped=tokio::signal::ctrl_c()=>{stopped?;break;},_=term.recv()=>break,
   Some(joined)=clients.join_next(),if !clients.is_empty()=>{if let Err(error)=joined{report_io("control_task_failed",&io::Error::other(error));}},
   accepted=socket.listener.accept(),if clients.len()<MAX_CONNECTIONS=>{let(stream,_)=accepted?;let state=state.clone();clients.spawn(async move{if let Err(error)=connection(stream,state).await{report_io("control_transport_failed",&error);}});}
  }}Ok(())
 }.await;
 if let Err(error)=&service_result{report_io("service_listener_failed",error);}
 clients.abort_all();while clients.join_next().await.is_some(){}
 let mut workers={let mut state=state.lock().expect("state");state.shutting_down=true;state.queue_enabled.clear();for a in state.activities.values(){a.cancel.cancel();}std::mem::take(&mut state.workers)};
 loop {
  while let Some(joined)=workers.join_next().await{if let Err(error)=joined{report_io("activity_task_failed",&io::Error::other(error));}}
  // Completion may enqueue eviction cleanup. Shutdown owns those tasks too.
  workers=std::mem::take(&mut state.lock().expect("state").workers);
  if workers.is_empty(){break;}
 }
 let mailbox_cleanup=state.lock().expect("state").mailboxes.stop();
 if let Err(error)=&mailbox_cleanup{report_io("service_cleanup_failed",error);}
 let cleanup=socket.remove();if let Err(error)=&cleanup{report_io("service_cleanup_failed",error);}
 drop(socket);drop(lock);service_result.and(mailbox_cleanup).and(cleanup)
}

#[cfg(test)]
mod tests {
 use super::*;
 use serde_json::json;
 #[tokio::test]
 async fn duplicate_start_preserves_running_host() {
  let dir=tempfile::tempdir().unwrap();let socket=dir.path().join("control.sock");
  let first=prepare(&socket,4).unwrap();
  let error=match prepare(&socket,4){Err(error)=>error,Ok(_)=>panic!("duplicate host acquired lock")};
  assert_eq!(error.kind(),io::ErrorKind::AddrInUse);
  assert!(error.to_string().contains("already owned by another process"));
  let client=UnixStream::connect(&socket).await.unwrap();
  let _connection=first.socket.listener.accept().await.unwrap();drop(client);drop(first);
  let _restarted=prepare(&socket,4).unwrap();
 }
 pub(super) fn trace(n:u8)->TraceId{format!("12345678-1234-4234-8234-{n:012}").parse().unwrap()}
 fn registration()->Registration {Registration{target:protocol::output::Target{producer_sockets:Default::default(), id:"monitor".into(),socket_path:"/tmp/monitor.sock".into(),select:protocol::output::Selection{kinds:vec![protocol::output::Kind::Diagnostic],components:vec![], surfaces:vec![], fields:vec![]}},scope:Scope::All}}
 pub(super) fn state(path:&Path)->Shared{let path=if path.is_dir(){path.join("units.json")}else{path.with_extension("units.json")};Arc::new(Mutex::new(State{mailboxes:mailbox_process().unwrap(),units:{let mut store=UnitStore::open(&path).unwrap();let marker=path.with_extension("session-id");if !marker.exists(){let id=store.open_session().unwrap();std::fs::write(marker,id).unwrap();}store},registrations:Default::default(),activities:BTreeMap::new(),workers:JoinSet::new(),completed:VecDeque::new(),max_active:4,queue:None,queue_enabled:BTreeMap::new(),queue_auto:BTreeSet::new(),queue_faults:BTreeMap::new(),shutting_down:false}))}
 pub(super) fn session(shared:&Shared)->String{let state=shared.lock().unwrap();state.units.test_session()}
 pub(super) fn request(n:u8,command:Command)->Request{Request{request_id:uuid::Uuid::new_v4().to_string().parse().expect("UUID"),protocol:HostProtocol::MrcHost,version:VERSION,trace_id:trace(n),command}}
 async fn connected_presence(state:&Shared)->(BufReader<UnixStream>,tokio::task::JoinHandle<io::Result<()>>,TraceId) {
  let(client,server)=UnixStream::pair().unwrap();let shared=state.clone();
  let task=tokio::spawn(async move{connection(server,shared).await});
  let mut client=BufReader::new(client);
  let mut bytes=protocol::codec::encode(&request(1,Command::AcquirePresence{}),MAX_REQUEST).unwrap();bytes.push(b'\n');
  client.get_mut().write_all(&bytes).await.unwrap();bytes.clear();client.read_until(b'\n',&mut bytes).await.unwrap();
  let response:Response=protocol::codec::decode(&bytes,MAX_RESPONSE).unwrap();
  let Reply::Presence{presence_id}=response.reply else{panic!("presence")};
  (client,task,presence_id)
 }
 #[tokio::test]
 async fn connection_eof_withdraws_multiple_specs_without_heartbeat_or_socket_probe(){
  let directory=tempfile::tempdir().unwrap();let state=state(directory.path());
  let(mut client,task,presence_id)=connected_presence(&state).await;
  let Reply::Registered{reference}=dispatch(&state,request(1,Command::Register{presence_id,registration:registration()})) else{panic!("register")};
  let mut second=registration();second.target.socket_path="/tmp/another.sock".into();
  dispatch(&state,request(2,Command::Register{presence_id,registration:second}));
  assert!(tokio::time::timeout(std::time::Duration::from_millis(40),client.read(&mut [0])).await.is_err());
  assert_eq!(state.lock().unwrap().registrations.list().len(),2);
  drop(client);tokio::time::timeout(std::time::Duration::from_secs(1),task).await.unwrap().unwrap().unwrap();
  assert!(state.lock().unwrap().registrations.list().is_empty());
  assert!(!state.lock().unwrap().registrations.satisfies(&[reference],trace(1),None));
 }
 #[tokio::test]
 async fn cancelled_connection_worker_and_unexpected_frames_withdraw_presence(){
  let directory=tempfile::tempdir().unwrap();let state=state(directory.path());
  for abort in [false,true]{
   let(mut client,task,presence_id)=connected_presence(&state).await;
   dispatch(&state,request(1,Command::Register{presence_id,registration:registration()}));
   if abort{task.abort();}else{client.get_mut().write_all(b"unexpected\n").await.unwrap();}
   let _=task.await;
   assert!(state.lock().unwrap().registrations.list().is_empty());
   assert!(matches!(dispatch(&state,request(2,Command::Register{presence_id,registration:registration()})),Reply::Error{code,..} if code.as_str()=="presence_lost"));
  }
 }
 #[test]
 fn composition_preserves_action_input_and_freezes_only_common_fields(){
  let original=json!({"protocol":"mrc-component","version":1,"trace_id":trace(1),"operation":"custom","input":{"prompt":"do work"},"config":{"opaque":{"provider":"untouched"}}});
  let composed=compose(original.clone(),trace(1),vec![registration().target]).unwrap();
  assert_eq!(composed["input"],original["input"]);assert_eq!(composed["config"],original["config"]);assert_eq!(composed["result_delivery"],"targets");
  assert!(compose(composed,trace(1),vec![]).is_err());assert!(compose(original,trace(2),vec![]).is_err());
 }
 fn acquire(state:&Shared)->TraceId{match dispatch(state,request(1,Command::AcquirePresence{})){Reply::Presence{presence_id,..}=>presence_id,_=>panic!("presence")}}
 #[test]
 fn definitions_are_owned_and_removed_by_reference(){
  let directory=tempfile::tempdir().unwrap();let state=state(directory.path());let presence_id=acquire(&state);
  let Reply::Registered{reference:first}=dispatch(&state,request(1,Command::Register{presence_id,registration:registration()})) else{panic!("register")};
  let mut updated=registration();updated.target.select.kinds=vec![protocol::output::Kind::Text];
  let Reply::Registered{reference:second}=dispatch(&state,request(2,Command::Register{presence_id,registration:updated.clone()})) else{panic!("replace")};
  assert_ne!(first,second);
  assert!(matches!(dispatch(&state,request(3,Command::Unregister{reference:first})),Reply::Error{..}));
  assert_eq!(state.lock().unwrap().registrations.list(),vec![updated]);
  assert!(matches!(dispatch(&state,request(3,Command::Unregister{reference:second})),Reply::Unregistered{}));
  assert!(state.lock().unwrap().registrations.list().is_empty());
 }
 #[tokio::test]
 async fn admitted_process_receives_snapshot_and_does_not_need_a_receiver(){
  let directory=tempfile::tempdir().unwrap();let file=directory.path().join("request.json");let state=state(&directory.path().join("targets.json"));let session=session(&state);
  let presence_id=acquire(&state);
  dispatch(&state,request(1,Command::Register{presence_id,registration:registration()}));
  let payload=json!({"protocol":"mrc-component","version":1,"trace_id":trace(3),"operation":"test","input":{},"config":{}});
  let invocation=Invocation{reporting_component:None,retention:Default::default(),endpoint:protocol::interfaces::invocation::Endpoint{client:None,ssh:None, discovery:None,command:"/bin/sh".into(),args:vec!["-c".into(),"cat > \"$1\"".into(),"fixture".into(),file.display().to_string()]},cwd:None,payload};
  assert!(matches!(dispatch(&state,request(3,Command::Submit{invocation,session_id:Some(session.clone()),mailbox:true,required_registrations:vec![]})),Reply::Submitted{..}));
  // Inspection reports the admission snapshot, even after live presence changes.
  dispatch(&state,request(1,Command::ReleasePresence{presence_id}));
  let later_presence=acquire(&state);
  let mut later=registration();later.target.id="later".into();later.target.socket_path="/tmp/later.sock".into();
  dispatch(&state,request(1,Command::Register{presence_id:later_presence,registration:later}));
  let Reply::Activity{activity,output_targets,..}=dispatch(&state,request(1,Command::Inspect{invocation_id:trace(3)})) else{panic!("inspection");};
  assert_eq!(activity.session_id.as_deref(),Some(session.as_str()));assert_eq!(output_targets,vec![registration().target]);
  let mut workers=std::mem::take(&mut state.lock().unwrap().workers);while let Some(result)=workers.join_next().await{result.unwrap();}
  let frozen:serde_json::Value=serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();assert_eq!(frozen["output_targets"].as_array().unwrap().len(),1);assert_eq!(frozen["result_delivery"],"targets");
  let Reply::Activity{activity,output_targets,..}=dispatch(&state,request(1,Command::Inspect{invocation_id:trace(3)})) else{panic!("settled inspection");};
  assert_eq!(activity.state,ActivityState::Exited);assert_eq!(json!(output_targets),frozen["output_targets"]);
  let state=state.lock().unwrap();let result=state.activities[&trace(3).to_string()].info.result.as_ref().unwrap();assert_eq!(result.exit_code,Some(0));assert!(!result.uncertain);
 }
 #[tokio::test]
 async fn missing_entry_is_a_core_failure(){
  let invocation=Invocation{reporting_component:None,retention:Default::default(),endpoint:protocol::interfaces::invocation::Endpoint{client:None,ssh:None, discovery:None,command:"/mrc-fixture-not-present".into(),args:vec![]},cwd:None,payload:json!({})};
  let result=crate::process::invoke(invocation,CancellationToken::new()).await;assert_eq!(result.code.unwrap().as_str(),"endpoint_spawn_failed");assert!(!result.uncertain);
 }
 #[test]
 fn a_new_host_never_restores_legacy_declarations(){
  let directory=tempfile::tempdir().unwrap();let path=directory.path().join("registrations.json");
  std::fs::write(&path,serde_json::to_vec(&json!({"version":3,"registrations":[registration()]})).unwrap()).unwrap();
  assert!(state(&path).lock().unwrap().registrations.list().is_empty());
 }
 #[tokio::test]
 async fn required_registration_rejection_precedes_admission_and_safe_retry_keeps_the_trace(){
  let directory=tempfile::tempdir().unwrap();let marker=directory.path().join("launched");let state=state(directory.path());
  let invocation=Invocation{reporting_component:None,retention:Default::default(),endpoint:protocol::interfaces::invocation::Endpoint{client:None,ssh:None, discovery:None,command:"/bin/sh".into(),args:vec!["-c".into(),format!("cat >/dev/null; touch {}",marker.display())]},cwd:None,payload:json!({"protocol":"mrc-component","version":1,"trace_id":trace(9),"operation":"test","input":{},"config":{}})};
  let missing=RegistrationRef{socket_path:registration().target.socket_path,presence_id:trace(1),registration_id:trace(2)};
  let reply=dispatch(&state,request(9,Command::Submit{invocation:invocation.clone(),session_id:None,mailbox:false,required_registrations:vec![missing]}));
  assert!(matches!(reply,Reply::Error{code,uncertain:false} if code.as_str()=="registration_missing"));
  assert!(state.lock().unwrap().activities.is_empty());assert!(!marker.exists());
  let presence_id=acquire(&state);
  let Reply::Registered{reference}=dispatch(&state,request(3,Command::Register{presence_id,registration:registration()})) else{panic!("register")};
  assert!(matches!(dispatch(&state,request(9,Command::Submit{invocation,session_id:None,mailbox:false,required_registrations:vec![reference]})),Reply::Submitted{..}));
  dispatch(&state,request(4,Command::ReleasePresence{presence_id}));
  let mut workers=std::mem::take(&mut state.lock().unwrap().workers);while let Some(result)=workers.join_next().await{result.unwrap();}
  assert!(marker.exists());
 }

}

#[cfg(test)]
fn dispatch(shared:&Shared,request:Request)->Reply {
 let reports=RequestReports::new(&request);
 dispatch_reported(shared,request,&reports)
}
