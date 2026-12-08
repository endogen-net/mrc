//! Live-instance delivery. Payload meaning belongs to the consuming component.
use crate::{TraceId, validation::{Invalid, Validate}};
use serde::{Deserialize, Serialize};
#[path="mailbox_discovery.rs"] mod discovery;
pub use discovery::*;
#[path="mailbox_outcomes.rs"] mod outcomes;
pub use outcomes::*;

pub const VERSION:u8=7;
/// Mailbox-owned address, never caller-selected or reissued. Allocation is
/// monotonic within a fresh service incarnation; absence never retargets.
#[derive(Debug,Clone,Copy,PartialEq,Eq,PartialOrd,Ord,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {pub service_id:TraceId,#[schemars(range(min=1))] pub allocation:std::num::NonZeroU64}
impl std::fmt::Display for Reference {
 fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{write!(f,"{}:{}",self.service_id,self.allocation)}
}
pub const MAX_FRAME:usize=3*1024*1024;
pub const MAX_MESSAGES:usize=64;
pub const MAX_BYTES:usize=1024*1024;
pub const MAX_SERVICE_BYTES:usize=16*MAX_BYTES;
pub const MAX_DISCOVERY_MEMBERS:usize=64;
pub const MAX_DISCOVERY_BYTES:usize=1024*1024;
pub const MAX_DISCOVERY_WAIT_MS:u16=1000;
/// Consumer reachability and immutable instance identity, composed in the
/// common request envelope. Usable without Host or an execution session.
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Binding {
 #[schemars(length(min=1,max=107),regex(pattern=r"^/[^\u0000]*$"))]
 pub socket_path:String,
 pub invocation_id:TraceId,
 pub mailbox_id:Reference,
 #[serde(default,skip_serializing_if="Option::is_none")]
 pub session_id:Option<String>,
}
impl Validate for Binding {
 fn validate(&self)->Result<(),Invalid>{
  super::runtime_gate::socket(std::path::Path::new(&self.socket_path))?;
  if let Some(id)=&self.session_id{super::state::identifier(id)?;}
  Ok(())
 }
}
use crate::commands::identifier as component_valid;

pub(crate) fn validate_payload(command:&serde_json::Value)->Result<(),Invalid>{
 if !command.is_object()||serde_json::to_vec(command).map_err(|_|Invalid("invalid command"))?.len()>MAX_BYTES{return Err(Invalid("invalid mailbox payload"));}
 Ok(())
}

#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="kebab-case")]
pub enum Protocol { MrcMailbox }
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
 pub protocol:Protocol, pub version:u8, pub request_id:TraceId, pub trace_id:TraceId,
 pub command:Command,
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Command {
 Ping,
 Create{instance_id:TraceId,component:String,set_id:Option<Reference>},
 CreateSet{},
 CloseSet{set_id:Reference},
 RemoveSet{set_id:Reference},
 Discover{set_id:Reference,after:Option<DiscoveryCursor>,wait_ms:u16},
 /// Consumer publishes its actual live payload contract once, before reading.
 PublishDescription{mailbox_id:Reference,instance_id:TraceId,description:LiveDescription},
 Describe{mailbox_id:Reference,instance_id:TraceId},
 Submit{mailbox_id:Reference,instance_id:TraceId,submission_id:TraceId,interface:String,version:u32,command:serde_json::Value},
 /// Consumer publishes a terminal owner result. This atomically records consumption.
 Respond{correlation:LiveCorrelation,outcome:LiveOutcome},
 /// Read/await an existing submission; never resubmit after an incomplete observation.
 Observe{correlation:LiveCorrelation,wait_ms:u16},
 /// End requester observation. Receipt-only pending delivery survives until ack;
 /// owner-reply submissions require a terminal outcome. Never reuse released IDs.
 ReleaseSubmission{correlation:LiveCorrelation},
 Inspect{mailbox_id:Reference,instance_id:TraceId},
 AwaitConsumption{mailbox_id:Reference,instance_id:TraceId,submission_id:TraceId,wait_ms:u16},
 /// Wait until new input arrives, the mailbox closes, or the timeout expires.
 WaitRead{mailbox_id:Reference,instance_id:TraceId,known:Vec<TraceId>,wait_ms:u16},
 /// A small replaceable owner-defined execution position, visible to inspectors.
 PublishPosition{mailbox_id:Reference,instance_id:TraceId,position:serde_json::Value},
 Read{mailbox_id:Reference,instance_id:TraceId,finish_if_empty:bool},
 Ack{mailbox_id:Reference,instance_id:TraceId,submission_ids:Vec<TraceId>},
 Close{mailbox_id:Reference,instance_id:TraceId},
 Retire{mailbox_id:Reference,instance_id:TraceId},
 /// End owner retention. Requires closed delivery and successfully retired routes.
 Remove{mailbox_id:Reference,instance_id:TraceId},
 Route{mailbox_id:Reference,instance_id:TraceId,connection:super::ssh::Connection},
}
impl Command {
 pub fn instance(&self)->Option<TraceId>{match self {
  Self::Ping|Self::CreateSet{..}|Self::CloseSet{..}|Self::RemoveSet{..}|Self::Discover{..}=>None,
  Self::Respond{correlation,..}|Self::Observe{correlation,..}|Self::ReleaseSubmission{correlation}=>Some(correlation.instance_id),
  Self::PublishDescription{instance_id,..}|Self::Describe{instance_id,..}|Self::Create{instance_id,..}|Self::Submit{instance_id,..}|Self::Inspect{instance_id,..}|Self::AwaitConsumption{instance_id,..}|Self::WaitRead{instance_id,..}|Self::PublishPosition{instance_id,..}|Self::Read{instance_id,..}|Self::Ack{instance_id,..}|Self::Close{instance_id,..}|Self::Retire{instance_id,..}|Self::Remove{instance_id,..}|Self::Route{instance_id,..}=>Some(*instance_id),
 }}
 pub fn mailbox(&self)->Option<Reference>{match self {
  Self::Respond{correlation,..}|Self::Observe{correlation,..}|Self::ReleaseSubmission{correlation}=>Some(correlation.mailbox_id),
  Self::PublishDescription{mailbox_id,..}|Self::Describe{mailbox_id,..}|Self::Submit{mailbox_id,..}|Self::Inspect{mailbox_id,..}|Self::AwaitConsumption{mailbox_id,..}|Self::WaitRead{mailbox_id,..}|Self::PublishPosition{mailbox_id,..}|Self::Read{mailbox_id,..}|Self::Ack{mailbox_id,..}|Self::Close{mailbox_id,..}|Self::Retire{mailbox_id,..}|Self::Remove{mailbox_id,..}|Self::Route{mailbox_id,..}=>Some(*mailbox_id),
  _=>None,
 }}
 pub fn set(&self)->Option<Reference>{match self {
  Self::Create{set_id,..}=>*set_id,Self::CloseSet{set_id}|Self::RemoveSet{set_id}|Self::Discover{set_id,..}=>Some(*set_id),_=>None,
 }}
 pub fn owner_only(&self)->bool{matches!(self,Self::ReleaseSubmission{..}|Self::Observe{..}|Self::CreateSet{..}|Self::CloseSet{..}|Self::RemoveSet{..}|Self::Discover{..}|Self::Describe{..}|Self::Create{..}|Self::Submit{..}|Self::Inspect{..}|Self::AwaitConsumption{..}|Self::Retire{..}|Self::Remove{..})}
}
impl Validate for Request {fn validate(&self)->Result<(),Invalid>{
 if self.version!=VERSION{return Err(Invalid("unsupported mailbox version"));}
 match &self.command {
  Command::PublishDescription{description,..}=>description.validate()?,
  Command::Discover{set_id,after,wait_ms}=>validate_discovery_query(*set_id,after.as_ref(),*wait_ms)?,
  Command::Create{component,..}=>if !component_valid(component){return Err(Invalid("invalid component identity"));},
  Command::Submit{interface,version,command,..}=>{validate_payload(command)?;if !component_valid(interface)||*version==0{return Err(Invalid("invalid live contract"));}},
  Command::Respond{correlation,outcome}=>{correlation.validate()?;outcome.validate()?;},
  Command::ReleaseSubmission{correlation}=>correlation.validate()?,
  Command::Observe{correlation,wait_ms}=>{correlation.validate()?;if *wait_ms>MAX_RESPONSE_WAIT_MS{return Err(Invalid("observation wait bound"));}},
  Command::Ack{submission_ids,..}=>if submission_ids.len()>MAX_MESSAGES{return Err(Invalid("acknowledgement bound"));},
  Command::WaitRead{known,wait_ms,..}=>if known.len()>MAX_MESSAGES || *wait_ms>1000{return Err(Invalid("read wait bound"));},
  Command::PublishPosition{position,..}=>validate_position(position)?,
  Command::AwaitConsumption{wait_ms,..}=>if *wait_ms>1000{return Err(Invalid("observation wait bound"));},
  Command::Route{connection,..}=>connection.validate()?, _=>{},
 }Ok(())
}}
#[derive(Debug,Clone,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {pub submission_id:TraceId,pub command:serde_json::Value}

pub(crate) fn validate_position(value:&serde_json::Value)->Result<(),Invalid>{
 if !value.is_object() || serde_json::to_vec(value).map_or(true,|v|v.len()>8192){return Err(Invalid("invalid live position"));}
 Ok(())
}

pub(crate) fn validate_snapshot(component:&str,pending:&[Message],acknowledged:&[TraceId])->Result<(),Invalid>{
 if !component_valid(component){return Err(Invalid("invalid component identity"));}
 if pending.len()+acknowledged.len()>MAX_MESSAGES{return Err(Invalid("mailbox message bound"));}
 if pending.iter().any(|m|!m.command.is_object()){return Err(Invalid("invalid mailbox payload"));}
 let mut ids=vec![];for id in pending.iter().map(|m|&m.submission_id).chain(acknowledged.iter()){
  if ids.contains(id){return Err(Invalid("duplicate mailbox submission"));}ids.push(*id);
 }
 let bytes=pending.iter().try_fold(0usize,|total,m|serde_json::to_vec(&m.command).map(|b|total.saturating_add(b.len()))).map_err(|_|Invalid("invalid mailbox payload"))?;
 if bytes>MAX_BYTES{return Err(Invalid("mailbox byte bound"));}
 Ok(())
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="type",rename_all="snake_case",deny_unknown_fields)]
pub enum Reply {
 Accepted,
 Created{mailbox_id:Reference,instance_id:TraceId},
 CreatedSet{set_id:Reference},
 Observation{observation:LiveObservation},
 Discovery{snapshot:DiscoverySnapshot},
 Description{mailbox_id:Reference,instance_id:TraceId,component:String,closed:bool,description:Option<LiveDescription>},
 Ready{socket_path:String,consumer_socket:String},
 Snapshot{#[serde(default,skip_serializing_if="Option::is_none")] position:Option<serde_json::Value>,mailbox_id:Reference,instance_id:TraceId,component:String,closed:bool,pending:Vec<Message>,acknowledged:Vec<TraceId>},
 Routed{mailbox_id:Reference,instance_id:TraceId,socket_path:String},
 Error{code:crate::message::ErrorCode,uncertain:bool},
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Response {
 pub protocol:Protocol,pub version:u8,pub request_id:TraceId,pub trace_id:TraceId,
 #[serde(default,skip_serializing_if="Option::is_none")] pub report_id:Option<String>,
 pub reply:Reply,
}
impl Validate for Response {fn validate(&self)->Result<(),Invalid>{
 if self.version!=VERSION{return Err(Invalid("unsupported mailbox version"));}
 if self.report_id.as_ref().is_some_and(|id|id.parse::<TraceId>().is_err()){return Err(Invalid("invalid mailbox report reference"));}
 match &self.reply {
  Reply::Observation{observation}=>observation.validate()?,
  Reply::Discovery{snapshot}=>snapshot.validate()?,
  Reply::Description{component,description,..}=>{if !component_valid(component){return Err(Invalid("invalid component"));}if let Some(d)=description{d.validate()?;if &d.component!=component{return Err(Invalid("live owner mismatch"));}}},
  Reply::Ready{socket_path,consumer_socket}=>{super::runtime_gate::socket(std::path::Path::new(socket_path))?;super::runtime_gate::socket(std::path::Path::new(consumer_socket))?;},
  Reply::Routed{socket_path,..}=>super::runtime_gate::socket(std::path::Path::new(socket_path))?,
  Reply::Snapshot{component,pending,acknowledged,position,..}=>{if let Some(value)=position{validate_position(value)?;}validate_snapshot(component,pending,acknowledged)?;},_=>{},
 }Ok(())
}}

#[cfg(test)] mod tests {
 use super::*;
 fn id()->TraceId{"12345678-1234-4234-8234-123456789abc".parse().unwrap()}
 fn response(reply:Reply)->Response{Response{protocol:Protocol::MrcMailbox,version:VERSION,request_id:id(),trace_id:id(),report_id:None,reply}}
 #[test]fn generic_commands_have_no_run_or_host_dependency(){
  let mut request=Request{protocol:Protocol::MrcMailbox,version:VERSION,request_id:id(),trace_id:id(),command:Command::Submit{mailbox_id:Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},interface:"test".into(),version:1,instance_id:id(),submission_id:id(),command:serde_json::json!({"type":"component_specific","arbitrary":{"nested":true}})}};
  assert!(request.validate().is_ok());request.version+=1;assert!(request.validate().is_err());
 }
 #[test]fn snapshots_reject_duplicate_and_cross_state_submission_ids(){
  let message=Message{submission_id:id(),command:serde_json::json!({"type":"anything"})};
  assert!(response(Reply::Snapshot{position:None,mailbox_id:Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},instance_id:id(),component:"test".into(),closed:false,pending:vec![message.clone(),message.clone()],acknowledged:vec![]}).validate().is_err());
  assert!(response(Reply::Snapshot{position:None,mailbox_id:Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},instance_id:id(),component:"test".into(),closed:false,pending:vec![message],acknowledged:vec![id()]}).validate().is_err());
 }
 #[test]fn description_has_independent_delivery_contract(){
  let schema=crate::schemas::generated::<Request>().to_string();
  assert!(schema.contains("await_consumption"));assert!(!schema.contains("set_reasoning_effort"));assert!(!schema.contains("session_id"));
  let mut reply=response(Reply::Accepted);reply.report_id=Some("not-a-report-id".into());assert!(reply.validate().is_err());
 }
}

/// Bounded immutable description of a consumer's live interface. Mailbox stores
/// it opaquely; only the consumer defines command validity and application.
#[derive(Debug,Clone,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LiveDescription {
 pub component:String,pub interface:String,pub version:u32,pub schema:serde_json::Value,
 #[serde(default,skip_serializing_if="Option::is_none")] pub response:Option<serde_json::Value>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub max_response_bytes:Option<usize>,
}
impl LiveDescription {
 pub fn commands(&self)->Result<Vec<crate::commands::Command<'_>>,Invalid>{crate::commands::declared(&self.schema,"type",false)}
}
impl Validate for LiveDescription {fn validate(&self)->Result<(),Invalid>{
 if !component_valid(&self.component)||!component_valid(&self.interface)||self.version==0||!self.schema.is_object()
  ||serde_json::to_vec(self).map_err(|_|Invalid("invalid live description"))?.len()>65536{return Err(Invalid("invalid live description"));}
 if self.response.is_some()!=self.max_response_bytes.is_some()||self.response.as_ref().is_some_and(|r|!r.is_object())
  ||self.max_response_bytes.is_some_and(|n|!(256..=MAX_RESPONSE_BYTES).contains(&n)){return Err(Invalid("invalid live response contract"));}
 for command in self.commands()?{if !crate::commands::identifier(command.operation){return Err(Invalid("invalid live operation identity"));}self.response_bound(command.operation)?;}
 Ok(())
}}

#[cfg(test)]
mod binding_tests {
 use super::{Binding,Reference};
 use crate::validation::Validate;

 #[test]
 fn standalone_control_mailbox_does_not_require_a_session() {
  let value=serde_json::json!({"mailbox_id":{"service_id":"00000000-0000-4000-8000-000000000099","allocation":1},"socket_path":"/selected/mailbox.sock","invocation_id":"12345678-1234-4234-8234-123456789abc"});
  let control:Binding=serde_json::from_value(value.clone()).unwrap();
  control.validate().unwrap();
  assert!(control.session_id.is_none());
  assert_eq!(serde_json::to_value(control).unwrap(),value);
 }

 #[test]
 fn legacy_mailbox_addresses_are_rejected_instead_of_resolved() {
  let id="12345678-1234-4234-8234-123456789abc";
  assert!(serde_json::from_value::<Binding>(serde_json::json!({"socket_path":"/selected/mailbox.sock","invocation_id":id})).is_err());
  assert!(serde_json::from_value::<super::Command>(serde_json::json!({"type":"create_set","set_id":id})).is_err());
  assert!(serde_json::from_value::<Reference>(serde_json::json!({"service_id":id,"allocation":0})).is_err());
  let legacy=serde_json::json!({"protocol":"mrc-mailbox","version":5,"request_id":id,"trace_id":id,"command":{"type":"ping"}});
  assert!(crate::codec::decode::<super::Request>(&serde_json::to_vec(&legacy).unwrap(),super::MAX_FRAME).is_err());
 }

 #[test]
 fn control_session_is_an_optional_bounded_opaque_reference() {
  let mut control=Binding{mailbox_id:Reference{service_id:"00000000-0000-4000-8000-000000000099".parse().unwrap(),allocation:1.try_into().unwrap()},socket_path:"/selected/mailbox.sock".into(),
   invocation_id:"12345678-1234-4234-8234-123456789abc".parse().unwrap(),session_id:Some("explicit-session".into())};
  control.validate().unwrap();
  let decoded:Binding=serde_json::from_value(serde_json::to_value(&control).unwrap()).unwrap();
  assert_eq!(decoded.session_id,control.session_id);
  for invalid in ["".to_owned(),"x".repeat(257),"nul\0session".into()] {
   control.session_id=Some(invalid);
   assert!(control.validate().is_err());
  }
 }
}
