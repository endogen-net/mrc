//! Shared stderr observation. The process owner retains all lifecycle policy.
use protocol::{error_store::{Descriptor,Append,Settle,APPEND_BYTES},report::{Frame,ObservationRef,FRAME_BYTES},observation::*};
use std::{io,path::PathBuf,sync::{Arc,Mutex,mpsc,atomic::{AtomicUsize,Ordering}},thread,time::Duration};
use base64::{Engine,engine::general_purpose::STANDARD};
use serde_json::{Value,json};
use sha2::{Sha256,Digest};
use std::collections::HashMap;
struct AttachmentState{offset:u64,hash:Sha256}
// Bound pending parser metadata, independently of archived byte/report counts.
const PARSER_METADATA_BYTES:usize=4*1024*1024;
static QUEUED:AtomicUsize=AtomicUsize::new(0);
const PROCESS_QUEUE:usize=32*1024*1024;
const OBSERVATION_QUEUE:usize=4*1024*1024;
#[derive(Clone)]pub struct RetentionSelection(Option<PathBuf>,bool);
impl RetentionSelection{
 pub fn disabled()->Self{Self(None,false)}
 pub fn upstream()->Self{Self(None,true)}
 pub fn enabled(&self)->bool{self.0.is_some()||self.1}
 pub fn path(&self)->Option<&std::path::Path>{self.0.as_deref()}
 /// Select the receiving local process only. Remote reporting travels upstream;
 /// never export a host-local archive path to an unrelated SSH host.
 pub fn configure_local(&self,command:&mut std::process::Command){
  command.env_remove("MRC_ERROR_UPSTREAM");
  if self.1{command.env("MRC_ERROR_UPSTREAM","1");}
  match self.path(){Some(path)=>{command.env("MRC_ERROR_SOCKET",path);},None=>{command.env_remove("MRC_ERROR_SOCKET");}}
 }
 pub fn socket(path:PathBuf)->io::Result<Self>{protocol::interfaces::runtime_gate::socket(&path).map_err(io::Error::other)?;Ok(Self(Some(path),false))}
 pub fn from_env()->io::Result<Self>{
  static SELECTED:std::sync::OnceLock<std::result::Result<RetentionSelection,String>>=std::sync::OnceLock::new();
  SELECTED.get_or_init(||match std::env::var_os("MRC_ERROR_SOCKET"){None=>match std::env::var_os("MRC_ERROR_UPSTREAM"){None=>Ok(Self::disabled()),Some(value)if value=="1"=>Ok(Self::upstream()),Some(_)=>Err("MRC_ERROR_UPSTREAM must be 1 when present".into())},Some(p)=>Self::socket(p.into()).map_err(|e|e.to_string())}).clone().map_err(|e|io::Error::new(io::ErrorKind::InvalidInput,e))
 }
}
/// Freeze the explicit retention selection before an observing executable admits
/// work. Producers that own no MRC boundary do not call this function.
pub fn initialize(component:&str,version:&str)->Result<(),i32>{
 match RetentionSelection::from_env(){Ok(_)=>Ok(()),Err(error)=>{
  let context=mrc_reporting::Reporter::new(component,version).context(None,None,None);
  let report=context.error("observer_configuration_failed","MRC_ERROR_SOCKET is invalid",mrc_reporting::io_facts(&error),Some(protocol::message::ErrorOutcome::Rejected),false);
  Err(if report.is_ok(){2}else{3})
 }}
}

struct Delivery{state:RetentionState,ack:u64,error:Option<serde_json::Map<String,Value>>,finished:bool}
enum Work{Bytes{offset:u64,bytes:Vec<u8>},Settle(Settle)}
struct Queued{work:Work,bytes:usize}
impl Drop for Queued{fn drop(&mut self){QUEUED.fetch_sub(self.bytes,Ordering::AcqRel);}}
#[must_use="explicit finish is required; dropping an observation does not establish settlement"]
pub struct Observation{
 descriptor:Descriptor,id:String,context:mrc_reporting::Context,selection:RetentionSelection,
 sender:Option<mpsc::SyncSender<Queued>>,delivery:Arc<Mutex<Delivery>>,
 attachments:HashMap<(String,String),AttachmentState>,parser_bytes:usize,parser_unavailable:bool,
 evidence:crate::retention_failure::Evidence,receiver:Option<crate::retention_failure::Receiver>,escalated:bool,
 #[cfg(feature="forward")]
 failure_signalled:bool,
 summary:ObservedReports,pending:Vec<u8>,oversized:bool,abnormal:bool,
 awaiting_selection:bool,
 // Only explicitly supervised owners may supply the terminal control summary.
 // Other valid reports remain evidence, not settlement of this invocation.
 terminal_cancel_stopped:bool,
 terminal_components:Option<Vec<String>>,
}
impl Observation{
 pub fn begin(descriptor:Descriptor,selection:RetentionSelection,context:mrc_reporting::Context)->Self{
  let id=mrc_reporting::fresh_id();let state=if selection.enabled(){RetentionState::Pending}else{RetentionState::Disabled};
  Self{terminal_cancel_stopped:false,terminal_components:None,awaiting_selection:false,evidence:Default::default(),receiver:None,escalated:false,
   #[cfg(feature="forward")]
   failure_signalled:false,attachments:HashMap::new(),parser_bytes:0,parser_unavailable:false,summary:ObservedReports{observation_ref:ObservationRef{observation_id:id.clone(),component:descriptor.expected.component.clone(),request_id:descriptor.expected.request_id.clone()},report_refs:Vec::new(),terminal_summary:None,reporting_state:ReportingState::Valid,retention_state:state.clone(),observed_bytes:0,acknowledged_bytes:0},descriptor,id,context,selection,sender:None,delivery:Arc::new(Mutex::new(Delivery{state,ack:0,error:None,finished:false})),pending:Vec::new(),oversized:false,abnormal:false}
 }
 /// Only the entry owner installs this receiver. Lower observers relay on stderr.
 pub fn on_retention_failure(&mut self,receiver:impl FnOnce(Value,&mut dyn std::io::Read)->io::Result<()>+Send+'static){self.receiver=Some(Box::new(receiver));}
 /// A downstream escalation is already stopping its producer. Do not terminate
 /// that producer while it is transferring the original evidence on stderr.
 pub fn archive_failed(&self)->bool{self.delivery.lock().expect("delivery state").error.is_some()}
 pub fn retention_failed(&self)->bool{self.escalated||self.archive_failed()}
 pub fn mark_abnormal(&mut self){self.abnormal=true;}
 /// Override report delivery without changing observation or archive policy.
 pub fn with_reporting(mut self,context:mrc_reporting::Context)->Self{self.descriptor.observer.component=context.component().into();self.context=context;self}
 pub fn reference(&self)->ObservationRef{self.summary.observation_ref.clone()}
 /// Select the reporting owner and, for prepared exec, its declared possible
 /// replacement. Trace and request IDs must match exactly, including absence.
 /// Call before allowing the selected producer to emit terminal records.
 pub fn scope_terminals(&mut self,owner:String,replacement:Option<String>){
  let mut components=vec![owner];if let Some(component)=replacement{if !components.contains(&component){components.push(component);}}
  self.terminal_components=Some(components);
 }
 /// Read correlated terminal control after draining stderr, before recording
 /// process settlement. This does not settle or acknowledge Error retention.
 pub fn terminal_cancel_stopped(&self)->bool {self.terminal_cancel_stopped}
 pub fn supervised_terminal(&self,eof:bool,exit:Option<i32>)->Result<Option<&TerminalSummary>,protocol::validation::Invalid>{
  use protocol::validation::Invalid;
  let components=self.terminal_components.as_ref().ok_or(Invalid("terminal scope missing"))?;
  if !self.pending.is_empty()||self.oversized||!eof||!self.attachments.is_empty(){return Err(Invalid("dependency reporting incomplete"));}
  let expected=&self.descriptor.expected;
  let trace=expected.trace_id.ok_or(Invalid("supervised trace missing"))?;
  let owner=self.summary.terminal_summary.as_ref().map_or(components[0].as_str(),|terminal|terminal.component.as_str());
  self.summary.terminal_for(owner,trace,expected.request_id.as_deref(),exit)
 }
 /// Keep pre-selection stderr in the existing transient evidence store. There
 /// is no environment fallback and no archive operation before the handoff.
 pub fn await_selection(mut self)->Self{self.awaiting_selection=true;self}
 pub fn select_retention(&mut self,selection:RetentionSelection)->io::Result<()>{
  if !self.awaiting_selection{return Err(io::Error::other("retention selection is already frozen"));}
  self.awaiting_selection=false;self.selection=selection;
  self.delivery.lock().expect("delivery state").state=if self.selection.enabled(){RetentionState::Pending}else{RetentionState::Disabled};
  if !self.selection.enabled()&&!self.escalated{self.evidence=Default::default();return Ok(());}
  if self.evidence.error.is_some(){self.fail_retention("preparation evidence capture failed");return Err(io::Error::other("preparation evidence capture failed"));}
  let mut evidence=std::mem::take(&mut self.evidence);
  let result=(||->io::Result<()>{
   use std::io::Read;
   let mut reader=evidence.reader()?;let mut offset=0;let mut bytes=[0;APPEND_BYTES];
   loop{let n=reader.read(&mut bytes)?;if n==0{break;}
    self.enqueue(Work::Bytes{offset,bytes:bytes[..n].to_vec()},n);offset+=n as u64;
   }Ok(())
  })();
  self.evidence=evidence;
  if let Err(error)=&result{self.fail_retention_native("read_preparation_evidence",error);}result
 }
 fn start(&mut self){
  if self.sender.is_some()||self.selection.0.is_none(){return;}
  let(tx,rx)=mpsc::sync_channel(OBSERVATION_QUEUE/APPEND_BYTES);self.sender=Some(tx);
  let socket=self.selection.0.as_ref().unwrap().clone();let shared=self.delivery.clone();let id=self.id.clone();let descriptor=self.descriptor.clone();
  let worker=thread::Builder::new().name("mrc-error-delivery".into()).spawn(move||{
   let mut first=true;
   while let Ok(queued)=rx.recv(){
    let result=match &queued.work{
     Work::Bytes{offset,bytes}=>{let a=Append{observation_id:id.clone(),offset:*offset,descriptor:first.then(||descriptor.clone()),data_base64:STANDARD.encode(bytes)};
      crate::archive::call(&socket,"append",serde_json::to_value(a).expect("append"))},
     Work::Settle(settle)=>crate::archive::call(&socket,"settle",serde_json::to_value(settle).expect("settle")),
    };
    match result{
     Ok(v)=>{let mut d=shared.lock().expect("delivery state");let Some(ack)=v["durable_through"].as_u64()else{d.state=RetentionState::Unconfirmed;d.error=Some(json!({"reason":"invalid archive acknowledgement"}).as_object().unwrap().clone());break;};
      let expected=match &queued.work{Work::Bytes{offset,bytes}=>offset+bytes.len()as u64,Work::Settle(_)=>d.ack};
      if ack!=expected||v["observation_id"]!=id{d.state=RetentionState::Unconfirmed;d.error=Some(json!({"reason":"archive acknowledgement mismatch"}).as_object().unwrap().clone());break;}
      d.ack=ack;first=false;
      if matches!(&queued.work,Work::Settle(_)){d.state=RetentionState::Durable;break;}
     },
     Err(e)=>{let mut d=shared.lock().expect("delivery state");d.state=RetentionState::Unconfirmed;let mut facts=mrc_reporting::io_facts(&e);facts.insert("phase".into(),json!("archive_exchange"));
      if let Some(refusal)=e.get_ref().and_then(|error|error.downcast_ref::<crate::archive::Refusal>()){facts.insert("archive_code".into(),json!(refusal.code));if let Some(id)=&refusal.report_id{facts.insert("archive_report_id".into(),json!(id));}}
      d.error=Some(facts);break;}
    }
   }
   let mut d=shared.lock().expect("delivery state");d.finished=true;
  });
  if let Err(error)=worker {self.fail_retention_native("spawn_archive_worker",&error);self.delivery.lock().expect("delivery state").finished=true;}
 }
 fn fail_retention(&mut self,message:&str){let mut d=self.delivery.lock().expect("delivery state");if d.error.is_none(){d.error=Some(json!({"reason":message}).as_object().unwrap().clone());d.state=RetentionState::Unconfirmed;}drop(d);self.sender=None;}
 fn fail_retention_native(&mut self,phase:&str,error:&io::Error){let mut d=self.delivery.lock().expect("delivery state");if d.error.is_none(){let mut facts=mrc_reporting::io_facts(error);facts.insert("phase".into(),json!(phase));d.error=Some(facts);d.state=RetentionState::Unconfirmed;}drop(d);self.sender=None;}
 fn enqueue(&mut self,work:Work,n:usize){
  if self.escalated||self.selection.0.is_none()||self.delivery.lock().expect("delivery state").error.is_some(){return;}
  self.start();
  if self.sender.is_none(){return;}
  if QUEUED.try_update(Ordering::AcqRel,Ordering::Acquire,|used|used.checked_add(n).filter(|next|*next<=PROCESS_QUEUE)).is_err(){self.fail_retention("process archive delivery queue exhausted");return;}
  let queued=Queued{work,bytes:n};
  if self.sender.as_ref().unwrap().try_send(queued).is_err(){self.fail_retention("observation archive delivery queue exhausted or disconnected");}
 }
 /// Feed original received bytes before interpreting them. Retention never blocks
 /// this method on a socket and cannot close the producer's pipe.
 pub fn stderr_bytes(&mut self,bytes:&[u8]){
  let capturing=self.selection.enabled()||self.escalated||self.awaiting_selection;
  if capturing {self.evidence.push(bytes);}
  let mut newly_captured=None;
  let base=self.summary.observed_bytes;self.summary.observed_bytes+=bytes.len()as u64;
  for (position,b) in bytes.iter().enumerate(){
   if !self.oversized{self.pending.push(*b);if self.pending.len()>FRAME_BYTES{self.pending.clear();self.oversized=true;self.summary.reporting_state=ReportingState::Malformed;}}
   if *b==b'\n'{if !self.oversized{match protocol::codec::decode::<Frame>(&self.pending[..self.pending.len()-1],FRAME_BYTES-1){
    Ok(Frame::Report(r))=>{
     if r.code==protocol::report::RETENTION_FAILURE {
      if !capturing&&!self.escalated {self.evidence.push(&self.pending);newly_captured=Some(position+1);}
      self.escalated=true;self.sender=None;
     }
     // A missing pre-admission identity is not invented. A supplied identity
     // must agree with the caller's expectation; retain the raw bytes unchanged.
     let expected=&self.descriptor.expected;
     if self.terminal_components.is_none() && (expected.component.as_ref().is_some_and(|component|component!=&r.component)
      || matches!((expected.trace_id,r.trace_id),(Some(expected),Some(actual))if expected!=actual)
      || matches!((&expected.request_id,&r.request_id),(Some(expected),Some(actual))if expected!=actual)){self.summary.reporting_state=ReportingState::Malformed;}

     if self.summary.report_refs.len()<16&&!self.summary.report_refs.contains(&r.report_id){self.summary.report_refs.push(r.report_id.clone());}
     let selected=self.terminal_components.as_ref().is_none_or(|components|components.contains(&r.component)&&r.trace_id==expected.trace_id&&r.request_id==expected.request_id);
     if let Some(t)=TerminalSummary::from_report(&r).filter(|_|selected){
      if let Some(previous)=&self.summary.terminal_summary {
       if self.terminal_components.is_some() || previous.instance_id==t.instance_id&&previous.request_id==t.request_id {
        if previous.component!=t.component||previous.instance_id!=t.instance_id||previous.trace_id!=t.trace_id||previous.request_id!=t.request_id
         || t.outcome!=protocol::message::ErrorOutcome::DeliveryFailed||!r.causes.as_ref().is_some_and(|c|c.contains(&previous.report_id))
         || previous.settlement.is_some()&&t.settlement.is_none(){self.summary.reporting_state=ReportingState::Malformed;}
       }
      }
      self.terminal_cancel_stopped=r.facts.get(protocol::report::CANCEL_WORK_STOPPED).and_then(|v|v.as_bool())==Some(true);
      self.summary.terminal_summary=Some(t);
     }
     if !self.parser_unavailable {if let Some(attachments)=r.attachments{for attachment in attachments {
      let cost=r.report_id.len()+attachment.name.len()+std::mem::size_of::<AttachmentState>()+128;
      if self.parser_bytes+cost>PARSER_METADATA_BYTES {self.parser_unavailable=true;self.attachments.clear();self.parser_bytes=0;self.summary.reporting_state=ReportingState::Unavailable;break;}
      self.parser_bytes+=cost;
      if self.attachments.insert((r.report_id.clone(),attachment.name),AttachmentState{offset:0,hash:Sha256::new()}).is_some(){self.summary.reporting_state=ReportingState::Malformed;}
     }}}
    },
    Ok(Frame::Evidence(e)) if !self.parser_unavailable=>{
     if let Some(state)=self.attachments.get_mut(&(e.report_id,e.name)) {
      let bytes=STANDARD.decode(e.data_base64).expect("validated base64");
      if state.offset!=e.offset {self.summary.reporting_state=ReportingState::Malformed;}
      state.offset=state.offset.saturating_add(bytes.len() as u64);state.hash.update(bytes);
     }else{self.summary.reporting_state=ReportingState::Malformed;}
    },
    Ok(Frame::End(e)) if !self.parser_unavailable=>{
     let cost=e.report_id.len()+e.name.len()+std::mem::size_of::<AttachmentState>()+128;
     if let Some(state)=self.attachments.remove(&(e.report_id,e.name)) {
      self.parser_bytes=self.parser_bytes.saturating_sub(cost);
      if state.offset!=e.bytes_emitted||format!("{:x}",state.hash.finalize())!=e.sha256 {self.summary.reporting_state=ReportingState::Malformed;}
     }else{self.summary.reporting_state=ReportingState::Malformed;}
    },
    Ok(_)=>{},Err(_)=>self.summary.reporting_state=ReportingState::Malformed,
   }}self.pending.clear();self.oversized=false;}
  }
  if let Some(offset)=newly_captured {self.evidence.push(&bytes[offset..]);}
  for (index,chunk) in bytes.chunks(APPEND_BYTES).enumerate(){self.enqueue(Work::Bytes{offset:base+(index*APPEND_BYTES)as u64,bytes:chunk.to_vec()},chunk.len());}
 }
 pub fn native_failure(&mut self,code:&str,message:&str,error:&io::Error,mut facts:serde_json::Map<String,Value>)->io::Result<String>{
  self.mark_abnormal();facts.extend(mrc_reporting::io_facts(error));let mut header=self.context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,code,message,facts)?;
  header.dependencies=Some(vec![self.reference()]);let report=self.context.emit(header)?;Ok(report.id().into())
 }
 pub fn finish(mut self,eof:bool,mut process:Value)->ObservedReports{
  if self.awaiting_selection{self.fail_retention("preparation Error selection was not confirmed");}
  if !self.pending.is_empty()||self.oversized||!eof||!self.attachments.is_empty() {if self.summary.reporting_state==ReportingState::Valid{self.summary.reporting_state=ReportingState::Incomplete;}}
  if self.abnormal {process["abnormal"]=json!(true);}
  if self.summary.observed_bytes>0||self.abnormal{self.enqueue(Work::Settle(Settle{observation_id:self.id.clone(),descriptor:(self.summary.observed_bytes==0).then(||self.descriptor.clone()),observed_bytes:self.summary.observed_bytes,eof,process:process.clone(),retention_gap:None}),0);}
  // At most one transport deadline; no reconnect/replay or indefinite join.
  self.sender=None;let start=std::time::Instant::now();
  if (self.summary.observed_bytes>0||self.abnormal)&&self.selection.0.is_some(){loop{if self.delivery.lock().expect("delivery state").finished{break;}if start.elapsed()>=Duration::from_secs(5){self.fail_retention("final archive acknowledgement unconfirmed");break;}thread::sleep(Duration::from_millis(1));}}
  let d=self.delivery.lock().expect("delivery state");self.summary.retention_state=d.state.clone();self.summary.acknowledged_bytes=d.ack;let error=d.error.clone();drop(d);
  if self.summary.observed_bytes==0&&!self.abnormal&&self.selection.0.is_some(){self.summary.retention_state=RetentionState::NotRequired;}
  if error.is_some()||self.escalated {
   self.summary.retention_state=RetentionState::Unconfirmed;
   let facts=json!({"destination":self.selection.0,"failure":error,"upstream_failure":self.escalated,
    "observation":self.reference(),"descriptor":self.descriptor,"observed_bytes":self.summary.observed_bytes,
    "acknowledged_bytes":self.summary.acknowledged_bytes,"retention":"unconfirmed","eof":eof,"process":process});
   if let Err(error)=self.evidence.deliver(&self.context,protocol::report::RETENTION_FAILURE,facts,self.receiver.take()) {
    let _=self.context.error("retention_escalation_failed","Required Error failure could not be propagated or journaled",mrc_reporting::io_facts(&error),None,true);
   }
  }
  if self.selection.1&&!self.escalated&&error.is_none()&&self.summary.observed_bytes>0 {
   let facts=json!({"observation":self.reference(),"descriptor":self.descriptor,"eof":eof,"observed_bytes":self.summary.observed_bytes});
   if let Err(error)=self.evidence.deliver(&self.context,protocol::report::UPSTREAM_EVIDENCE,facts,None){
    self.summary.retention_state=RetentionState::Unconfirmed;
    let _=self.context.error("retention_escalation_failed","Upstream evidence delivery failed",mrc_reporting::io_facts(&error),None,true);
   }
  }
  self.summary
 }
}

/// Build one boundary descriptor without recording successful invocation history.
/// Retention selection is explicit and invalid configuration is never disabled.
pub fn for_request(owner:&str,version:&str,expected:protocol::error_store::Expected,ssh:bool)->io::Result<Observation> {
 Ok(for_request_selected(owner,version,expected,ssh,RetentionSelection::from_env()?))
}
/// Explicit per-invocation selection, used by runtime composition.
pub fn for_request_selected(owner:&str,version:&str,expected:protocol::error_store::Expected,ssh:bool,selection:RetentionSelection)->Observation {
 let context=mrc_reporting::Reporter::new(owner,version).context(expected.trace_id,None,None);
 let descriptor=protocol::error_store::Descriptor {
  observer:protocol::error_store::Emitter{component:owner.into(),instance_id:mrc_reporting::instance_id().into()},
  boundary_kind:if ssh{protocol::error_store::BoundaryKind::SshTransport}else{protocol::error_store::BoundaryKind::MrcProcess},expected,source_exclusions:Vec::new(),
 };
 Observation::begin(descriptor,selection,context)
}
#[cfg(feature="forward")]
impl Observation {
 /// Cancellation-safe adapter: completed reads enter the engine before the next
 /// await. The caller continues to own the pipe and its cancellation/cleanup.
 pub async fn drain<R:tokio::io::AsyncRead+Unpin>(&mut self,reader:&mut R,eof:&mut bool)->io::Result<()> {
  use tokio::io::AsyncReadExt;
  let mut bytes=[0u8;8192];
  while !*eof {
   if !self.failure_signalled&&self.archive_failed(){self.failure_signalled=true;return Err(io::Error::other("required Error retention failed"));}
   let n=tokio::select!{n=reader.read(&mut bytes)=>n?,_=tokio::time::sleep(Duration::from_millis(10))=>continue};if n==0{*eof=true;}else{self.stderr_bytes(&bytes[..n]);}}
  if !self.failure_signalled&&self.escalated{self.failure_signalled=true;return Err(io::Error::other("downstream required Error retention failed"));}
  Ok(())
 }
 /// Finish transport acknowledgements off the asynchronous pipe-draining task.
 pub async fn finish_async(self,eof:bool,process:Value)->io::Result<ObservedReports> {
  let context=self.context.clone();let reference=self.reference();
  tokio::task::spawn_blocking(move||self.finish(eof,process)).await.map_err(|error|{
   let error=io::Error::other(error);let mut facts=mrc_reporting::io_facts(&error);facts.insert("phase".into(),json!("finish_observation"));
   if let Ok(mut header)=context.header(protocol::report::Level::Error,protocol::report::Disposition::Observation,"observation_settlement_failed","Observation settlement task failed",facts){header.dependencies=Some(vec![reference]);let _=context.emit(header);}error
  })
 }
}

#[cfg(test)]
mod backpressure_tests {
 use super::*;
 #[test]
 fn disabled_entry_receiver_does_not_spool_ordinary_stderr(){
  let expected=protocol::error_store::Expected{component:None,trace_id:None,request_id:None,operation:None,executable:None};
  let mut observation=for_request_selected("entry","test",expected,false,RetentionSelection::disabled());
  observation.on_retention_failure(|_,_|panic!("ordinary unselected evidence is not an emergency"));
  observation.stderr_bytes(b"ordinary failure\n");
  assert_eq!(observation.evidence.bytes,0);
  assert_eq!(observation.finish(true,json!({"exit_code":1})).retention_state,RetentionState::Disabled);
 }
 #[test]
 fn saturated_delivery_queue_keeps_draining_and_reports_one_retention_gap(){
  let reporter=mrc_reporting::Reporter::with_writer("observer","test",io::sink());
  let descriptor=Descriptor{observer:protocol::error_store::Emitter{component:"observer".into(),instance_id:mrc_reporting::instance_id().into()},boundary_kind:protocol::error_store::BoundaryKind::MrcProcess,expected:protocol::error_store::Expected{component:None,trace_id:None,request_id:None,operation:None,executable:None},source_exclusions:vec![]};
  let mut observation=Observation::begin(descriptor,RetentionSelection::socket("/synthetic/slow.sock".into()).unwrap(),reporter.context(None,None,None));
  // Pause the delivery consumer at its actual bounded channel. No socket or
  // alternate archive is substituted in production; this isolates backpressure.
  let(sender,receiver)=mpsc::sync_channel(OBSERVATION_QUEUE/APPEND_BYTES);observation.sender=Some(sender);
  let start=std::time::Instant::now();let chunk=[b'x';8192];
  for _ in 0..768{observation.stderr_bytes(&chunk);}
  assert!(start.elapsed()<Duration::from_secs(2));
  assert!(observation.pending.len()<=FRAME_BYTES);assert!(QUEUED.load(Ordering::Acquire)<=PROCESS_QUEUE);
  assert!(observation.delivery.lock().unwrap().error.is_some());
  drop(receiver);observation.delivery.lock().unwrap().finished=true;
  let summary=observation.finish(true,json!({"exit_code":0}));
  assert_eq!(summary.observed_bytes,6*1024*1024);assert_eq!(summary.acknowledged_bytes,0);
  assert_eq!(summary.retention_state,RetentionState::Unconfirmed);assert_eq!(summary.reporting_state,ReportingState::Malformed);
 }
}
