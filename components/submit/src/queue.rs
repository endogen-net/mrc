//! Preparation owns AI recovery input. Host schedules opaque packages; Queue stores them.
use crate::adapter::Failure;
use protocol::{TraceId,interfaces::{host,submit,submit_queue as api},validation::Validate};
use serde_json::json;
use tokio::io::{AsyncReadExt,AsyncWriteExt};
use tokio_util::sync::CancellationToken;
fn fresh()->TraceId{uuid::Uuid::new_v4().to_string().parse().expect("UUID")}
struct Client<'a>{config:&'a api::Config,cancel:&'a CancellationToken}
impl Client<'_>{
 async fn host(&self,trace:TraceId,command:host::Command)->Result<host::Reply,Failure>{
  let request=host::Request{protocol:host::HostProtocol::MrcHost,version:host::VERSION,trace_id:trace,request_id:fresh(),command};
  let mut bytes=protocol::codec::encode(&request,host::MAX_REQUEST).map_err(|e|Failure::new("input_invalid").native(&e))?;bytes.push(b'\n');
  let mut sent=false;
  let work=async{
   let mut stream=tokio::net::UnixStream::connect(&self.config.host_socket_path).await.map_err(|e|Failure::new("dependency_io_failed").native(&e))?;
   sent=true;
   stream.write_all(&bytes).await.map_err(|e|Failure::uncertain("dependency_io_failed").native(&e))?;
   let mut reply=Vec::new();stream.take((host::MAX_RESPONSE+2) as u64).read_to_end(&mut reply).await.map_err(|e|Failure::uncertain("dependency_io_failed").native(&e))?;
   if reply.last()!=Some(&b'\n')||reply[..reply.len()-1].contains(&b'\n'){return Err(Failure::uncertain("dependency_error").at("host_framing"));}
   let response:host::Response=protocol::codec::decode_detailed(&reply,host::MAX_RESPONSE+1).map_err(|e|Failure::uncertain("dependency_error").native(&e))?;
   if response.request_id!=request.request_id||response.trace_id!=trace{return Err(Failure::uncertain("dependency_error").at("host_correlation"));}
   if let host::Reply::Error{code,uncertain}=response.reply{
    let mut f=Failure::new("dependency_error");f.code=code.to_string();f.uncertain=uncertain;f.causes.extend(response.report_id);return Err(f);
   }
   if let host::Command::QueueData{command}=&request.command {
    let host::Reply::QueueData{result}=&response.reply else{return Err(Failure::uncertain("dependency_error").at("queue_receipt"));};
    command.validate_result(result).map_err(|e|Failure::uncertain("dependency_error").native(&e))?;
   }
   Ok(response.reply)
  };
  let outcome=tokio::select!{r=tokio::time::timeout(std::time::Duration::from_secs(self.config.timeout_seconds),work)=>Some(r),_=self.cancel.cancelled()=>None};
  match outcome{Some(Ok(r))=>r,Some(Err(e))=>{let mut f=Failure::new("dependency_timeout").native(&e);f.uncertain=sent;Err(f)},None=>{let mut f=Failure::new("cancelled");f.uncertain=sent;Err(f)}}
 }
 async fn status(&self,queue:&str,after:i64,limit:usize)->Result<host::QueueStatus,Failure>{
  match self.host(fresh(),host::Command::QueueStatus{queue_id:queue.into(),after_number:after,limit}).await?{
   host::Reply::Queue{status} if status.queue_id==queue=>Ok(status),_=>Err(Failure::new("dependency_error").at("queue_status")),
  }
 }
 async fn package(&self,queue:&str,trace:TraceId,handoff:bool)->Result<protocol::interfaces::queue::QueuedSubmission,Failure>{
  let mut bytes=Vec::new();let mut total=None;
  loop{match self.host(fresh(),host::Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueRead{queue_id:queue.into(),invocation_id:trace,offset:bytes.len(),max_bytes:65536}}).await?{
   host::Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Bytes{invocation_id,offset,total_bytes,bytes:chunk,handoff:actual,..}}
    if invocation_id==trace&&offset==bytes.len()&&actual==handoff&&total_bytes<=host::MAX_REQUEST&&total.is_none_or(|t|t==total_bytes)=>{
     total=Some(total_bytes);bytes.extend(chunk);if bytes.len()==total_bytes{break;}if bytes.len()==offset{return Err(Failure::new("dependency_error"));}
    },_=>return Err(Failure::new("dependency_error").at("queue_read")),
  }}
  let package:protocol::interfaces::queue::QueuedSubmission=serde_json::from_slice(&bytes).map_err(|e|Failure::new("input_invalid").native(&e))?;
  package.validate(trace).map_err(|e|Failure::new("input_invalid").native(&e))?;
  if package.queue_id!=queue{return Err(Failure::new("input_invalid"));}Ok(package)
 }
}
/// Validate Submit's own input before changing it. No runtime/profile resolution
/// or model dispatch is needed merely to prepare an edited package.
fn prepare(mut package:protocol::interfaces::queue::QueuedSubmission,trace:TraceId,previous:Option<TraceId>,text:Option<&str>,acknowledge:bool)->Result<protocol::interfaces::queue::QueuedSubmission,Failure>{
 let mut request:submit::Request=protocol::codec::decode_detailed(&serde_json::to_vec(&package.invocation.payload).expect("JSON"),submit::MAX_REQUEST).map_err(|e|Failure::new("input_invalid").native(&e))?;
 if request.0.operation!="run"{return Err(Failure::new("input_invalid").at("queue_submission"));}
 if let Some(text)=text{package.text=text.into();}
 let previous=previous.or(request.0.input.submission.previous_trace_id);
 request.0.trace_id=trace;request.0.request_id=Some(mrc_reporting::fresh_id());
 request.0.input.submission.path=protocol::interfaces::run::SubmissionPath::Queue;
 request.0.input.submission.previous_trace_id=previous;
 request.0.input.submission.previous_interaction_id=None;
 request.0.input.prompt=match previous{
  Some(previous)=>format!("This task is being resumed after an interruption or explicit stop. The previous execution may have made partial or complete progress; completion is unconfirmed. Inspect current state and the previous State interaction and handoff before repeating actions. Avoid duplicating effects. Previous State trace: {previous}.\n\nOriginal task:\n{}",package.text),
  None=>package.text.clone(),
 };
 // Resubmittable packages never retain a previous instance's consumer route.
 request.0.mailbox=None;
 if acknowledge{request.0.operation="recover".into();package.mailbox=false;}
 request.validate().map_err(|e|Failure::new("input_invalid").native(&e))?;
 package.invocation.payload=serde_json::to_value(request).expect("Submit request");
 package.validate(trace).map_err(|e|Failure::new("input_invalid").native(&e))?;Ok(package)
}
pub async fn run(request:&api::Request,cancel:&CancellationToken)->Result<host::QueueStatus,Failure>{
 let client=Client{config:&request.0.config,cancel};let queue=&request.0.input.queue_id;
 let (trace,command)=match &request.0.input.action{
  api::Action::Stop{}=>(fresh(),host::Command::QueueStop{queue_id:queue.clone(),command:protocol::interfaces::run::RuntimeControl::Steering{text:"Stop the current task gracefully. Do not continue ordinary task work. After already-dispatched tool work has settled, provide a concise handoff describing completed progress, remaining work, important references, and uncertainties, then finish your response. Do not interrupt ongoing external operations merely to stop quickly.".into()}}),
  api::Action::Start{session_id}=>{
   let status=client.status(queue,0,1).await?;
   if status.unresolved_handoffs.is_empty(){(fresh(),host::Command::QueueStart{queue_id:queue.clone(),session_id:session_id.clone()})}
   else{
    if status.unresolved_handoffs.len()!=1||!status.active.is_empty(){return Err(Failure::new("conflict"));}
    let previous=status.unresolved_handoffs[0];let trace=fresh();
    let submission=prepare(client.package(queue,previous,true).await?,trace,Some(previous),None,false)?;
    (trace,host::Command::QueueResume{session_id:session_id.clone(),previous,submission})
   }
  },
  api::Action::Edit{number,..}|api::Action::Delete{number,..}=>{
   let status=client.status(queue,number-1,1).await?;
   let item=status.items.first().filter(|i|i.position==*number).ok_or_else(||Failure::new("not_found"))?;
   let previous=item.invocation_id;
   if let api::Action::Edit{prompt,..}=&request.0.input.action{
    let package=client.package(queue,previous,false).await?;let expected_text=package.text.clone();
    let submission=prepare(package,previous,None,Some(prompt),false)?;
    (fresh(),host::Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueReplace{queue_id:queue.clone(),number:*number,expected_trace_id:previous,expected_text,submission}})
   }else if status.unresolved_handoffs.contains(&previous){
    if !status.active.is_empty(){return Err(Failure::new("conflict"));}
    let package=client.package(queue,previous,true).await?;let trace=fresh();
    let session_id=match &request.0.input.action{api::Action::Delete{session_id:Some(id),..}=>id.clone(),_=>return Err(Failure::invalid("queue_acknowledgement","input.action.session_id","A Host session is required to acknowledge interrupted recording"))};
    let acknowledgement=prepare(package.clone(),trace,Some(previous),None,true)?.invocation;
    let restorable=prepare(package,fresh(),Some(previous),None,false)?;
    (trace,host::Command::QueueAbandon{session_id,previous,acknowledgement,restorable})
   }else{(fresh(),host::Command::QueueData{command:protocol::interfaces::queue::SubmissionCommand::QueueDelete{queue_id:queue.clone(),number:*number}})}
  },
 };
 match client.host(trace,command).await?{
  host::Reply::Queue{status} if status.queue_id==*queue=>Ok(status),
  host::Reply::QueueData{result:protocol::interfaces::queue::SubmissionResult::Accepted{queue_id}} if queue_id==*queue=>client.status(queue,0,16).await,
  _=>Err(Failure::uncertain("dependency_error").at("queue_mutation_receipt")),
 }
}
pub fn entry(value:serde_json::Value,boundary:&mut crate::error_path::Boundary)->i32{
 let request:api::Request=match serde_json::from_value(value){Ok(r)=>r,Err(e)=>return crate::preparation_failure(boundary,&[],Failure::new("input_invalid").native(&e),None,None,2)};
 if let Err(e)=request.validate(){return crate::preparation_failure(boundary,&[],Failure::new("input_invalid").native(&e),None,None,2);}
 let trace=request.0.trace_id;let id=request.0.request_id.clone();let targets=&request.0.output_targets;
 let runtime=match tokio::runtime::Builder::new_current_thread().enable_all().build(){Ok(r)=>r,Err(e)=>return crate::preparation_failure(boundary,targets,Failure::new("dependency_error").native(&e),Some(trace),id,1)};
 let result=runtime.block_on(async{
  let cancel=CancellationToken::new();let stop=cancel.clone();
  let mut term=tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).map_err(|e|Failure::new("dependency_error").native(&e))?;
  let signal=tokio::spawn(async move{tokio::select!{_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}stop.cancel();});
  let result=run(&request,&cancel).await;signal.abort();let _=signal.await;result
 });
 match result{
  Err(f)=>crate::preparation_failure(boundary,targets,f,Some(trace),id,1),
  Ok(status)=>{
   let mut product=json!({"protocol":"mrc-component","version":1,"trace_id":trace,"result":status});if let Some(id)=id{product["request_id"]=id.into();}
   let result=if request.0.result_delivery==protocol::output::ResultDelivery::Stdout{crate::delivery::json(1,&product)}else{crate::publication::Publisher::new(targets,trace,"mrc-submit",mrc_reporting::instance_id()).emit(protocol::output::Kind::Result,&product);Ok(())};
   match result{Ok(())=>0,Err(e)=>crate::preparation_failure(boundary,targets,Failure::new("output_delivery_failed").native(&e),Some(trace),request.0.request_id.clone(),3)}
  }
 }
}

#[cfg(test)]mod tests{
 use super::*;
 fn package()->protocol::interfaces::queue::QueuedSubmission{
  let trace=fresh();let ep=json!({"command":"/bin/false","args":["invoke"]});
  serde_json::from_value(json!({"queue_id":"queue","text":"original task","mailbox":true,"invocation":{"endpoint":ep,"cwd":null,"payload":{"protocol":"mrc-component","version":1,"trace_id":trace,"operation":"run","input":{"actor":{"kind":"user"},"selection":{"type":"scoped","scope_id":"history","instructions":"","paths":[]},"runtime":{"type":"profile","directory":"/profiles","name":"test","expected_revision":null},"prompt":"original task"},"config":{"setup_endpoint":ep,"auth_endpoint":ep,"consolidate_endpoint":ep}}}})).unwrap()
 }
 #[test]fn resume_and_edit_use_original_text_once_and_preserve_selection(){
  let p=package();let previous=p.trace().unwrap();let next=fresh();let selection=p.invocation.payload["input"]["selection"].clone();
  let resumed=prepare(p,next,Some(previous),None,false).unwrap();
  assert!(resumed.invocation.payload.get("mailbox").is_none());
  let edited=prepare(resumed,next,None,Some("edited task"),false).unwrap();
  let input=&edited.invocation.payload["input"];
  assert_eq!(input["selection"],selection);assert_eq!(input["actor"],json!({"kind":"user"}));
  assert_eq!(input["submission"]["previous_trace_id"],json!(previous));
  let prompt=input["prompt"].as_str().unwrap();assert!(prompt.ends_with("edited task"));assert_eq!(prompt.matches("Original task:").count(),1);assert!(!prompt.contains("original task"));
 }
 #[test]fn abandonment_has_separate_acknowledgement_and_restorable_identities(){
  let p=package();let previous=p.trace().unwrap();let ack=prepare(p.clone(),fresh(),Some(previous),None,true).unwrap();let restored=prepare(p,fresh(),Some(previous),None,false).unwrap();
  assert_eq!(ack.invocation.payload["operation"],"recover");assert!(ack.invocation.payload.get("mailbox").is_none());assert!(!ack.mailbox);
  assert_eq!(restored.invocation.payload["operation"],"run");assert!(restored.mailbox);assert_ne!(ack.trace().unwrap(),restored.trace().unwrap());assert_ne!(previous,restored.trace().unwrap());
 }
 #[test]fn expanded_prompt_limit_is_checked_before_any_queue_change(){
  let p=package();let previous=p.trace().unwrap();assert!(prepare(p,fresh(),Some(previous),Some(&"x".repeat(submit::MAX_PROMPT)),false).is_err());
 }
}
