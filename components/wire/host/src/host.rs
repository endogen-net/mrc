//! Request composition and process control. Component output never traverses Host.
use super::queue::{QueuedSubmission, QueueItemPreview};
use serde::{Serialize,Deserialize};
use crate::{TraceId,validation::{Invalid,Validate},output::Target};
use super::invocation::{Endpoint,absolute,endpoint};
use crate::validation::identifier;
pub const VERSION:u8=36;
// Recovery supplies both an acknowledgement and a restorable bounded package.
pub const MAX_REQUEST:usize=40*1024*1024;
pub const MAX_RESPONSE:usize=2*1024*1024;
pub const MAX_PAYLOAD:usize=16*1024*1024;
pub const MAX_PROMPT:usize=1024*1024;
pub const MAX_ACTIVITY_PAGE:usize=16;
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveSource {pub set_id:super::mailbox::Reference,pub invocation_id:TraceId}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="kebab-case")]
pub enum HostProtocol {MrcHost}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {pub request_id:TraceId,pub protocol:HostProtocol,#[schemars(extend("const" = VERSION))] pub version:u8,pub trace_id:TraceId,pub command:Command}
#[derive(Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("allOf"=serde_json::json!([
 {"if":{"required":["retention"],"properties":{"retention":{"const":"prepared"}}},"then":{"required":["reporting_component"]}},
 {"if":{"required":["reporting_component"]},"then":{"properties":{"payload":{"required":["trace_id"]}}}}
])))]
pub struct Invocation {pub endpoint:Endpoint,pub cwd:Option<String>,pub payload:serde_json::Value,
 /// Explicit reporting owner for common terminal settlement. None is a plain
 /// process contract; never infer an owner from an executable filename.
 #[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]
 #[schemars(length(min=1),extend("x-mrc-max-bytes"=256),transform=crate::schemas::non_nullable)]
 pub reporting_component:Option<String>,
 #[serde(default)] pub retention:super::invocation::Retention}
impl Invocation {
 pub fn validate(&self)->Result<(),Invalid>{
  endpoint(&self.endpoint)?;if let Some(cwd)=&self.cwd{absolute(cwd)?;}
  if let Some(component)=&self.reporting_component {
   crate::report::bounded(component,256)?;
   serde_json::from_value::<crate::TraceId>(self.payload.get("trace_id").cloned().ok_or(Invalid("supervised invocation requires trace_id"))?).map_err(|_|Invalid("invalid supervised trace_id"))?;
   if let Some(id)=self.payload.get("request_id"){crate::report::bounded(id.as_str().ok_or(Invalid("invalid supervised request_id"))?,256)?;}
  }
  if self.retention==super::invocation::Retention::Prepared && self.reporting_component.is_none(){return Err(Invalid("prepared invocation requires reporting_component"));}
  if !self.payload.is_object()||serde_json::to_vec(&self.payload).map_err(|_|Invalid("invalid payload"))?.len()>MAX_PAYLOAD{return Err(Invalid("invalid payload"));}
  Ok(())
 }
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Scope {All,Session{session_id:String},Activity{trace_id:TraceId}}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Registration {pub target:Target,pub scope:Scope}
impl Registration {
 pub fn matches(&self,trace:TraceId,session:Option<&str>)->bool {match &self.scope {Scope::All=>true,Scope::Session{session_id}=>session==Some(session_id.as_str()),Scope::Activity{trace_id}=>trace==*trace_id}}
}
impl Validate for Registration {fn validate(&self)->Result<(),Invalid>{self.target.validate()?;if let Scope::Session{session_id}=&self.scope{identifier(session_id)?;}Ok(())}}
/// A registration generation, not merely an owner's presence. Replacements fence old submissions.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistrationRef {pub socket_path:String,pub presence_id:TraceId,pub registration_id:TraceId}
impl Validate for RegistrationRef {fn validate(&self)->Result<(),Invalid>{super::runtime_gate::socket(std::path::Path::new(&self.socket_path))}}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="operation",rename_all="snake_case",deny_unknown_fields)]
pub enum Command {
 
 /// Create an independent Host ordering session.
 OpenSession{},
 /// Close an idle Host session; does not cancel work.
 CloseSession{session_id:String},
 /// Host the Queue-owned data interface. This is not a scheduling operation.
 QueueData{command:super::queue::SubmissionCommand},
 /// Acquire once and retain the connection after acknowledgement. EOF/error
 /// withdraws every registration of this owner; no subsequent frames are sent.
 AcquirePresence{},ReleasePresence{presence_id:TraceId},
 Register{presence_id:TraceId,registration:Registration},Unregister{reference:RegistrationRef},
 /// Read current output registrations.
 Registrations{},
 Submit{invocation:Invocation,#[serde(default)] session_id:Option<String>,#[serde(default)] mailbox:bool,#[serde(default)] required_registrations:Vec<RegistrationRef>},
 /// A composed unit's owner process may submit sequential children using its ID.
 SubmitUnit{invocation:Invocation,session_id:String},
 SubmitChild{invocation:Invocation,session_id:String,unit_id:TraceId,mailbox:bool,required_registrations:Vec<RegistrationRef>},
 
 /// Read ordering and interruption facts.
 UnitStatus{session_id:String},
 /// Atomic ownership and active interaction view; excludes unit coordinators.
 
 /// Read the exact current unit and live interaction bindings.
 SessionExecution{session_id:String},
 /// Deliberate restart administration, not a generic unit control or replay.
 
 /// Explicitly resolve an interruption; does not replay abandoned work.
 ResolveInterruption{session_id:String,expected_interruption:TraceId},
 
 /// Retain an explicitly composed unresolved submission; does not start work.
 QueueAppend{submission:QueuedSubmission},
 
 /// Select continuation after current work; enabling while idle does not start.
 QueueAutostart{queue_id:String,on:bool},
 QueueResume{session_id:String,previous:TraceId,submission:QueuedSubmission},
 QueueAbandon{session_id:String,previous:TraceId,acknowledgement:Invocation,restorable:QueuedSubmission},
 
 /// Read a bounded page and retained interruption facts.
 QueueStatus{queue_id:String,#[serde(default)] after_number:i64,#[serde(default="queue_page_limit")] limit:usize},
 /// Admit a drain for a collection without unresolved handoffs; Submit owns interrupted continuation.
 QueueStart{queue_id:String,session_id:String},
 /// Disable continuation and submit supplied Run steering; acceptance is not consumption or settlement.
 QueueStop{queue_id:String,command:RuntimeControl},
 
 /// Read process, transport retirement and frozen admission facts.
 Inspect{invocation_id:TraceId},
 
 /// Read a bounded activity page.
 List{#[serde(default)] session_id:Option<String>,#[serde(default)] after_id:Option<TraceId>,#[serde(default="list_limit")] limit:usize},
 
 /// Read open exact-instance delivery targets; service failure remains an error.
 ListMailboxes{session_id:String},
 /// Read discovery sources actually allocated for this session's executions.
 LiveSources{session_id:String},
 /// Observe one immutable runtime discovery set through Host's relay.
 LiveDiscover{set_id:super::mailbox::Reference,after:Option<super::mailbox::DiscoveryCursor>,wait_ms:u16},
 /// Deliver to an exact member of a runtime set; no owner interpretation.
 LiveSubmit{mailbox_id:super::mailbox::Reference,set_id:super::mailbox::Reference,instance_id:TraceId,submission_id:TraceId,interface:String,version:u32,command:serde_json::Value},
 /// Observe an owner outcome. With no set, address the exact activity mailbox.
 LiveObserve{set_id:Option<super::mailbox::Reference>,correlation:super::mailbox::LiveCorrelation,wait_ms:u16},
 /// End exact submission observation; receipt-only delivery still awaits consumption.
 LiveReleaseSubmission{set_id:Option<super::mailbox::Reference>,correlation:super::mailbox::LiveCorrelation},
 /// Generic delivery to an exact activity binding. Only the consumer interprets the payload.
 
 /// Deliver an opaque command to an exact instance; no replay or semantic interpretation.
 MailboxSubmit{mailbox_id:super::mailbox::Reference,invocation_id:TraceId,submission_id:TraceId,interface:String,version:u32,command:serde_json::Value},
 
 /// Read acceptance and consumption facts.
 MailboxInspect{invocation_id:TraceId},
 
 /// Read the attached consumer live-command contract.
 MailboxDescribe{invocation_id:TraceId},
 
 /// Request Host process cancellation; requested is not settled.
 Cancel{invocation_id:TraceId},
 /// Read active Host processes.
 Status{},
}
pub const MAX_QUEUE_PAGE:usize=100;
pub fn queue_page_limit()->usize{16}
pub fn validate_queue_page(after_number:i64,limit:usize)->Result<(),Invalid>{
 if after_number<0 || !(1..=MAX_QUEUE_PAGE).contains(&limit){return Err(Invalid("invalid queue page bounds"));} Ok(())
}
fn list_limit()->usize{MAX_ACTIVITY_PAGE}
impl Validate for Request {fn validate(&self)->Result<(),Invalid>{
 if self.version!=VERSION{return Err(Invalid("unsupported host version"));}
 match &self.command {
 Command::QueueData{command}=>command.validate()?,
 Command::Register{registration,..}=>registration.validate()?,
 Command::Unregister{reference}=>reference.validate()?,
 Command::Submit{invocation,session_id,mailbox:_,required_registrations}=>{if required_registrations.len()>crate::output::MAX_TARGETS{return Err(Invalid("too many required registrations"));}for reference in required_registrations{reference.validate()?;}invocation.validate()?;if let Some(id)=session_id{identifier(id)?;}},
 Command::SubmitUnit{invocation,session_id}=>{identifier(session_id)?;invocation.validate()?;},
 Command::SubmitChild{invocation,session_id,required_registrations,..}=>{identifier(session_id)?;invocation.validate()?;if required_registrations.len()>crate::output::MAX_TARGETS{return Err(Invalid("too many required registrations"));}for r in required_registrations{r.validate()?;}},
 Command::SessionExecution{session_id}|Command::UnitStatus{session_id}|Command::ResolveInterruption{session_id,..}=>identifier(session_id)?,
 Command::QueueStatus{queue_id,after_number,limit}=>{identifier(queue_id)?;validate_queue_page(*after_number,*limit)?;},
 Command::QueueAppend{submission}=>submission.validate(self.trace_id)?,
 Command::QueueResume{session_id,previous,submission}=>{identifier(session_id)?;submission.validate(self.trace_id)?;if *previous==self.trace_id{return Err(Invalid("recovery requires a new identity"));}},
 Command::QueueAbandon{session_id,previous,acknowledgement,restorable}=>{identifier(session_id)?;acknowledgement.validate()?;let next=restorable.trace()?;restorable.validate(next)?;if next==*previous||next==self.trace_id||*previous==self.trace_id{return Err(Invalid("recovery requires new identities"));}},
 Command::QueueStop{queue_id,command}=>{identifier(queue_id)?;command.validate()?;},
 Command::QueueAutostart{queue_id,..}=>identifier(queue_id)?,
 Command::QueueStart{queue_id,session_id}=>{identifier(queue_id)?;identifier(session_id)?;},
 Command::CloseSession{session_id}|Command::ListMailboxes{session_id}=>identifier(session_id)?,
 Command::MailboxSubmit{interface,version,command,..}|Command::LiveSubmit{interface,version,command,..}=>{
  super::mailbox::validate_payload(command)?;
  if !crate::commands::identifier(interface)||interface.len()>64||*version==0{return Err(Invalid("invalid live contract"));}
 },
 Command::LiveReleaseSubmission{correlation,..}=>correlation.validate()?,
 Command::LiveObserve{correlation,wait_ms,..}=>{correlation.validate()?;if *wait_ms>super::mailbox::MAX_RESPONSE_WAIT_MS{return Err(Invalid("observation wait bound"));}},
 Command::LiveSources{session_id}=>identifier(session_id)?,
 Command::LiveDiscover{set_id,after,wait_ms}=>super::mailbox::validate_discovery_query(*set_id,after.as_ref(),*wait_ms)?,
 Command::List{limit,session_id,..}=>{if !(1..=MAX_ACTIVITY_PAGE).contains(limit){return Err(Invalid("invalid limit"));}if let Some(id)=session_id{identifier(id)?;}},_=>{}
 }Ok(())
}}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Response {pub request_id:TraceId,#[serde(default,deserialize_with="crate::deserialize_present",skip_serializing_if="Option::is_none")]pub report_id:Option<String>,pub protocol:HostProtocol,#[schemars(extend("const" = VERSION))] pub version:u8,pub trace_id:TraceId,pub reply:Reply}
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExitStatus {pub exit_code:Option<i32>,pub signal:Option<i32>,pub cancellation_requested:bool,pub uncertain:bool,pub code:Option<crate::message::ErrorCode>}
#[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ActivityState {Waiting,Running,Cancelling,Interrupted,Exited}
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActivityInfo {pub invocation_id:TraceId,pub session_id:Option<String>,pub state:ActivityState,pub result:Option<ExitStatus>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub live_source:Option<LiveSource>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub mailbox_retirement:Option<MailboxRetirement>}
/// Transport cleanup is independent of the supervised process exit.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="state",rename_all="snake_case",deny_unknown_fields)]
pub enum MailboxRetirement {Pending,Retired,Failed{code:crate::message::ErrorCode,uncertain:bool}}
/// Immutable dispatch facts, retained after unit release. Order is Host-process-local;
/// zero means not dispatched (waiting/interrupted). Coordinator processes are not Runs.
#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionInfo {pub unit_id:Option<TraceId>,pub coordinator:bool,pub order:u64}
#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Reply {
 SessionOpened{session_id:String},SessionClosed{session_id:String},
 QueueData{result:super::queue::SubmissionResult},
 Presence{presence_id:TraceId},PresenceReleased{},
 Registered{reference:RegistrationRef},Unregistered{},Registrations{registrations:Vec<Registration>},Accepted{},
 Submitted{invocation_id:TraceId},
 Units{session_id:String,active:Option<TraceId>,waiting:Vec<TraceId>,interruption:Option<TraceId>,previous_executions:Vec<TraceId>},
 SessionExecution{session_id:String,unit_id:Option<TraceId>,interactions:Vec<ActivityInfo>,control_target:Option<TraceId>},
 Queue{status:QueueStatus},
 /// Exact admission snapshot, not current registrations or proof of delivery.
 Activity{activity:ActivityInfo,execution:ExecutionInfo,output_targets:Vec<Target>,queued:bool},Activities{activities:Vec<ActivityInfo>,next_after:Option<TraceId>},
 MailboxDescription{mailbox_id:super::mailbox::Reference,invocation_id:TraceId,component:String,closed:bool,description:Option<super::mailbox::LiveDescription>},
 LiveSources{session_id:String,sources:Vec<LiveSource>},
 LiveDiscovery{snapshot:super::mailbox::DiscoverySnapshot},
 LiveObservation{observation:super::mailbox::LiveObservation},
 Mailboxes{invocation_ids:Vec<TraceId>},Mailbox{invocation_id:TraceId,component:String,#[serde(default,skip_serializing_if="Option::is_none")] position:Option<serde_json::Value>,closed:bool,pending:Vec<super::mailbox::Message>,acknowledged:Vec<TraceId>},
 CancelRequested{invocation_id:TraceId,requested:bool},Status{active:Vec<TraceId>},
 Error{code:crate::message::ErrorCode,uncertain:bool},
}
impl Validate for ActivityInfo {
 fn validate(&self)->Result<(),Invalid>{
  if self.live_source.as_ref().is_some_and(|s|s.invocation_id!=self.invocation_id)||self.state==ActivityState::Waiting&&self.live_source.is_some(){return Err(Invalid("invalid activity discovery source"));}
  if let Some(session)=&self.session_id{identifier(session)?;}
  if (self.state==ActivityState::Exited)!=self.result.is_some(){return Err(Invalid("activity completion mismatch"));}
  if self.mailbox_retirement.is_some()&&self.state!=ActivityState::Exited{return Err(Invalid("retirement before process settlement"));}
  if let Some(result)=&self.result {
   if result.exit_code.is_some_and(|n|!(0..=255).contains(&n))||result.signal.is_some_and(|n|n<=0)||result.exit_code.is_some()&&result.signal.is_some(){return Err(Invalid("invalid process exit"));}
   if result.signal.is_some()&&!result.uncertain{return Err(Invalid("signal settlement unknown"));}
  }Ok(())
 }
}
pub fn validate_execution(session_id: &str, unit_id: &Option<TraceId>, interactions: &[ActivityInfo], control_target: &Option<TraceId>) -> Result<(), Invalid> {
    identifier(session_id)?;
    if interactions.len() > 256 { return Err(Invalid("too many interactions")); }
    for activity in interactions {
        activity.validate()?;
        if activity.session_id.as_deref() != Some(session_id) || unit_id.is_none()
            || !matches!(activity.state, ActivityState::Running | ActivityState::Cancelling) {
            return Err(Invalid("invalid Session execution"));
        }
    }
    if control_target.is_some() && (interactions.len() != 1 || *control_target != interactions.first().map(|a| a.invocation_id)) {
        return Err(Invalid("invalid control target"));
    }
    Ok(())
}
impl Validate for Response {fn validate(&self)->Result<(),Invalid>{
 if self.version!=VERSION{return Err(Invalid("unsupported host response"));}
 if let Some(id)=&self.report_id{crate::report::uuid(id)?;}
 if matches!(&self.reply,Reply::Error{..})!=self.report_id.is_some(){return Err(Invalid("service error reference mismatch"));}
 match &self.reply {
  Reply::QueueData{result}=>result.validate()?,
  Reply::SessionExecution{session_id,unit_id,interactions,control_target}=>validate_execution(session_id,unit_id,interactions,control_target)?,
  Reply::Units{session_id,waiting,previous_executions,..}=>{identifier(session_id)?;if waiting.len()>1024||previous_executions.len()>2048{return Err(Invalid("unit status bound"));}},
  Reply::Queue{status}=>status.validate()?,
  Reply::SessionOpened{session_id}|Reply::SessionClosed{session_id}=>identifier(session_id)?,
  Reply::Registered{reference}=>reference.validate()?,
  Reply::Activity{activity,output_targets,..}=>{activity.validate()?;crate::output::validate_targets(output_targets)?;},
  Reply::Activities{activities,next_after}=>{
   if activities.len()>MAX_ACTIVITY_PAGE||next_after.is_some()&&activities.last().map(|a|a.invocation_id)!=*next_after{return Err(Invalid("invalid activity page"));}
   for activity in activities{activity.validate()?;}
  },
  Reply::Registrations{registrations}=>{if registrations.len()>crate::output::MAX_TARGETS{return Err(Invalid("registration bound"));}for r in registrations{r.validate()?;}},
  Reply::Status{active}=>if active.len()>128{return Err(Invalid("active activity bound"));},
  Reply::LiveSources{session_id,sources}=>{
   identifier(session_id)?;
   let mut sets=std::collections::BTreeSet::new();
   if sources.len()>64||sources.iter().any(|s|!sets.insert(s.set_id.to_string())){return Err(Invalid("invalid live sources"));}
  },
  Reply::LiveDiscovery{snapshot}=>snapshot.validate()?,
  Reply::LiveObservation{observation}=>observation.validate()?,
  Reply::Mailboxes{invocation_ids}=>if invocation_ids.len()>64{return Err(Invalid("active mailbox bound"));},
  Reply::MailboxDescription{component,description,..}=>{super::mailbox::validate_snapshot(component,&[],&[])?;if let Some(d)=description{d.validate()?;if &d.component!=component{return Err(Invalid("live owner mismatch"));}}},
  Reply::Mailbox{component,pending,acknowledged,position,..}=>{if let Some(value)=position{super::mailbox::validate_position(value)?;}super::mailbox::validate_snapshot(component,pending,acknowledged)?;},_=>{}
 }Ok(())
}}
// Queue stop is an explicit Run-steering composition, not generic delivery policy.
use mrc_wire_provider::control::RuntimeControl;

#[cfg(test)]
mod control_tests {
 use super::*;
 use serde_json::json;
 #[test]
 fn mailbox_relay_validates_transport_not_owner_command_semantics() {
  let id="00000000-0000-4000-8000-000000000001";
  let raw=json!({"protocol":"mrc-host","version":VERSION,"request_id":id,"trace_id":id,"command":{"operation":"mailbox_submit","mailbox_id":{"service_id":id,"allocation":1},"invocation_id":id,"submission_id":id,"interface":"future-owner-control","version":1,"command":{"type":"future_owner_operation"}}});
  serde_json::from_value::<Request>(raw.clone()).unwrap().validate().unwrap();
  let mut bad=raw.clone();bad["command"]["command"]=json!([]);
  assert!(serde_json::from_value::<Request>(bad).unwrap().validate().is_err());
  let mut old=raw;old["command"]["operation"]=json!("control");
  assert!(serde_json::from_value::<Request>(old).is_err());
 }
}

/// Unprepared client submission. No presence generations or resolved output routes.
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueueStatus {
 pub queue_id:String,pub autostart:bool,pub enabled:bool,pub active:Vec<TraceId>,pub queued_active:Option<TraceId>,pub pending_count:usize,
 pub items:Vec<QueueItemPreview>,pub more:bool,pub fault:Option<String>,
 /// Extracted submissions with admission not confirmed. Never replayed automatically.
 pub unresolved_handoffs:Vec<TraceId>,
}
impl Validate for QueueStatus {fn validate(&self)->Result<(),Invalid>{
 identifier(&self.queue_id)?;
 if self.queued_active.is_some_and(|id|!self.active.contains(&id)){return Err(Invalid("invalid queued activity"));}
 if self.items.len()>MAX_QUEUE_PAGE||self.active.len()>64||self.unresolved_handoffs.len()>1024{return Err(Invalid("invalid queue status"));}
 for item in &self.items{if item.position<1||item.prompt_prefix.chars().count()>160||!matches!(item.state.as_str(),"reserved"|"reserved current"|"pending"|"deleted"|"in flight"|"interrupted"|"stopping"){return Err(Invalid("invalid queue preview"));}}
 Ok(())
}}

#[cfg(test)]
mod queue_contract_tests {
 use super::*;
 use serde_json::json;
 #[test]fn supervised_invocations_require_explicit_bounded_correlation(){
  let mut invocation=queued().invocation;invocation.retention=super::super::invocation::Retention::Prepared;
  assert!(invocation.validate().is_ok());
  invocation.reporting_component=None;assert!(invocation.validate().is_err());
  invocation.reporting_component=Some("mrc-submit".into());
  invocation.payload.as_object_mut().unwrap().remove("trace_id");assert!(invocation.validate().is_err());
  invocation.payload["trace_id"]=json!(id());invocation.payload["request_id"]=json!(null);assert!(invocation.validate().is_err());
  invocation.payload["request_id"]=json!("request");assert!(invocation.validate().is_ok());
  invocation.reporting_component=Some("".into());assert!(invocation.validate().is_err());
 }
 fn id()->TraceId{"12345678-1234-4234-8234-123456789abc".parse().unwrap()}
 fn queued()->QueuedSubmission{
  QueuedSubmission{text:"hello".into(),invocation:Invocation{reporting_component:Some("mrc-submit".into()),retention:Default::default(),endpoint:super::super::invocation::Endpoint{client:None,command:"/usr/bin/mrc-submit".into(),args:vec!["invoke".into()],ssh:None,discovery:None},cwd:None,payload:json!({"protocol":"mrc-component","version":1,"trace_id":id(),"operation":"run","input":{"prompt":"hello"},"config":{}})},queue_id:"session".into(),mailbox:true,origin_id:None}
 }
 #[test]fn sessions_are_explicit_and_old_goal_protocol_is_rejected(){
  let mut request=Request{request_id:id(),protocol:HostProtocol::MrcHost,version:VERSION,trace_id:id(),command:Command::Submit{invocation:queued().invocation,session_id:None,mailbox:true,required_registrations:vec![]}};
  request.validate().unwrap();request.version=20;assert!(request.validate().is_err());
  let mut old=serde_json::to_value(request).unwrap();old["version"]=json!(VERSION);old["command"]["goal_id"]=json!("organizer");
  assert!(serde_json::from_value::<Request>(old).is_err());
  assert!(serde_json::from_value::<Scope>(json!({"type":"goal","goal_id":"organizer"})).is_err());
  let mut old=serde_json::to_value(queued()).unwrap();old["session_id"]=json!("session");assert!(serde_json::from_value::<QueuedSubmission>(old).is_err());
 }
 #[test]fn queued_packages_exclude_transport_state_and_resolved_targets(){
  let mut package=queued();package.validate(id()).unwrap();
  let other="12345678-1234-4234-8234-123456789abd".parse().unwrap();assert!(package.validate(other).is_err());
  package.invocation.payload["output_targets"]=json!([{"id":"receiver","socket_path":"/tmp/receiver.sock","select":{"kinds":["diagnostic"]}}]);assert!(package.validate(id()).is_err());
  let mut value=serde_json::to_value(queued()).unwrap();value["required_registrations"]=json!([]);assert!(serde_json::from_value::<QueuedSubmission>(value).is_err());
 }
 #[test]fn queue_byte_reads_and_status_are_bounded(){
  let make=|offset,max_bytes|Request{request_id:id(),protocol:HostProtocol::MrcHost,version:VERSION,trace_id:id(),command:Command::QueueData{command:crate::queue::SubmissionCommand::QueueRead{queue_id:"session".into(),invocation_id:id(),offset,max_bytes}}};
  make(0,65536).validate().unwrap();assert!(make(0,65537).validate().is_err());assert!(make(usize::MAX,1).validate().is_err());
  let status=QueueStatus{queue_id:"session".into(),autostart:false,enabled:false,active:vec![],queued_active:None,pending_count:0,items:vec![],more:false,fault:None,unresolved_handoffs:vec![]};status.validate().unwrap();
 }
}

/// Host-owned stop facts. Steering acceptance/consumption are not settlement.
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueueStopEvent {pub phase:QueueStopPhase,pub invocation_id:TraceId,pub queue_id:String,pub settlement:Option<ExitStatus>}
#[derive(Clone,Copy,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum QueueStopPhase {Requested,SteeringAccepted,SteeringConsumed,SteeringUnconfirmed,SteeringRejected,Stopped,SettlementUnconfirmed}

/// Projection of native service commands into the common
/// independent adapter envelope. The service enum remains the authority.
pub fn command_requests<C:schemars::JsonSchema>()->serde_json::Value {
 crate::commands::project_requests::<Command,C>()
}
