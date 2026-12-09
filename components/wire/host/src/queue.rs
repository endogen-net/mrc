//! Managed submission collections and handoffs, alongside the read-only legacy State export.
use serde::{Serialize,Deserialize};
use serde_json::Value;
use crate::{TraceId, validation::{Invalid, Validate}};
use crate::validation::identifier;
pub use super::queue_commands::{SubmissionCommand, SubmissionResult, SUBMISSION_INTERFACE, submission_requests, submission_response_schema};
type Result<T> = std::result::Result<T,Invalid>;
pub const MAX_REQUEST:usize=128*1024*1024;
// An extracted package can occupy a full Host request plus its Queue envelope.
pub const MAX_RESPONSE:usize=MAX_REQUEST;

/// Metadata and atomic changes for retained submission collections. No Goal semantics.
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Collection {
 pub queue_id:String,
 pub name:Option<String>,
 pub revision:i64,
 pub live_count:usize,
}
pub fn collection_name(name:Option<&str>)->Result<()> {
 if let Some(name)=name {
  if name.is_empty() || name.len()>64 || !name.as_bytes()[0].is_ascii_alphanumeric()
   || !name.bytes().all(|c|c.is_ascii_alphanumeric()||c==b'_'||c==b'-') {
   return Err(Invalid("collection name must be 1–64 ASCII letters, digits, underscores or hyphens, starting with a letter or digit"));
  }
 }
 Ok(())
}
impl Collection {
 pub fn validate(&self)->Result<()> {identifier(&self.queue_id)?;collection_name(self.name.as_deref())?;if self.revision<0||self.live_count>1024{return Err(Invalid("invalid collection metadata"));}Ok(())}
}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="kind",rename_all="snake_case",deny_unknown_fields)]
pub enum TransferSelection {All,Items{item_ids:Vec<crate::TraceId>}}
impl TransferSelection {
 pub fn validate(&self)->Result<()> {
  if let Self::Items{item_ids}=self {if item_ids.is_empty()||item_ids.len()>1024||item_ids.iter().enumerate().any(|(i,id)|item_ids[..i].contains(id)){return Err(Invalid("invalid transfer item selection"));}}
  Ok(())
 }
}
#[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum DestinationPolicy {RequireEmpty,Append}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MovedItem {pub item_id:crate::TraceId,pub source_number:i64,pub destination_number:i64}
#[derive(Debug,Clone,Copy,PartialEq,Eq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(rename_all="snake_case")]
pub enum ChangeRejection {DestinationNotEmpty,ItemsBlocked,ItemsNotFound,SameCollection}
#[derive(Debug,Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="kind",rename_all="snake_case",deny_unknown_fields)]
pub enum CollectionChange {
 Transferred{source_queue_id:String,destination_queue_id:String,items:Vec<MovedItem>},
 Cleared{queue_id:String,removed_count:usize},
 Rejected{reason:ChangeRejection},
}
impl CollectionChange {
 pub fn validate(&self)->Result<()> {
  match self {
   Self::Transferred{source_queue_id,destination_queue_id,items}=>{
    identifier(source_queue_id)?;identifier(destination_queue_id)?;
    if source_queue_id==destination_queue_id||items.len()>1024{return Err(Invalid("invalid collection transfer"));}
    let mut ids=std::collections::HashSet::new();let mut previous=0;let mut destination=0;
    for item in items {if item.source_number<=previous||item.destination_number<=destination||!ids.insert(item.item_id){return Err(Invalid("invalid moved item mapping"));}previous=item.source_number;destination=item.destination_number;}
   },
   Self::Cleared{queue_id,removed_count}=>{identifier(queue_id)?;if *removed_count>1024{return Err(Invalid("invalid clear count"));}},
   Self::Rejected{..}=>{},
  }Ok(())
 }
}

#[derive(Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {pub database_path:String}
// Retained State export contract only. Not accepted as a current Queue snapshot.
fn legacy_status_valid(s:&str)->bool {matches!(s,"pending"|"claimed"|"completed"|"failed"|"aborted"|"unknown")}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform=required_item_fields)]
pub struct LegacyItem {
 pub id:String,pub goal_id:String,pub position:i64,pub revision:i64,
 pub text:String,pub input_origin:String,pub execution:serde_json::Map<String,Value>,
 pub status:String,pub created_at:String,#[serde(deserialize_with="Option::deserialize")] pub claim_id:Option<String>,#[serde(deserialize_with="Option::deserialize")] pub claimed_at:Option<String>,
 #[serde(deserialize_with="Option::deserialize")] pub settled_at:Option<String>,#[serde(deserialize_with="Option::deserialize")] pub result:Option<Value>,
}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Snapshot { pub goal_id:String,pub paused:bool,pub next_position:i64,pub items:Vec<LegacyItem> }
fn required_item_fields(schema:&mut schemars::Schema) {
 let required=schema.ensure_object().entry("required").or_insert(serde_json::json!([])).as_array_mut().expect("required fields");
 for field in ["claim_id","claimed_at","settled_at","result"] {required.push(serde_json::json!(field));}
}
impl Snapshot {
 pub fn validate(&self)->Result<()> {
  identifier(&self.goal_id)?;
  if self.next_position<1 {return Err(Invalid("invalid next queue position"));}
  let mut ids=std::collections::HashSet::new();let mut positions=std::collections::HashSet::new();let mut claims=std::collections::HashSet::new();let mut active=0;
  for item in &self.items {
   identifier(&item.id)?;
   if item.goal_id!=self.goal_id || item.position<1 || item.position>=self.next_position || item.revision<0
    || item.text.trim().is_empty() || !matches!(item.input_origin.as_str(),"user"|"system"|"flow") || !legacy_status_valid(&item.status)
    || !ids.insert(&item.id) || !positions.insert(item.position) {return Err(Invalid("invalid retained queue item"));}
   if let Some(claim)=&item.claim_id {identifier(claim)?;if !claims.insert(claim){return Err(Invalid("duplicate claim"));}}
   match item.status.as_str() {
    "pending" if item.claim_id.is_some() || item.claimed_at.is_some() || item.settled_at.is_some() || item.result.is_some()=>return Err(Invalid("invalid pending item")),
    "claimed" => {active+=1;if item.revision==i64::MAX || item.claim_id.is_none() || item.claimed_at.is_none() || item.settled_at.is_some() || item.result.is_some(){return Err(Invalid("invalid active claim"));}},
    "completed"|"failed"|"aborted"|"unknown" if item.claim_id.is_none() || item.claimed_at.is_none() || item.settled_at.is_none()=>return Err(Invalid("invalid settled item")),
    _=>(),
   }
  }
  if active>1 {return Err(Invalid("multiple active claims"));}Ok(())
 }
}
#[derive(serde::Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportResult {pub queues:Vec<Snapshot>,pub next_after_goal:Option<String>}

#[derive(Clone,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueuedSubmission {pub invocation:super::host::Invocation,pub queue_id:String,pub mailbox:bool,
 /// Queue-owned original text for display and replacement; the invocation is opaque.
 pub text:String,
 /// Optional producer identity, outside the prompt and independent of activity IDs.
 #[serde(default,skip_serializing_if="Option::is_none")] pub origin_id:Option<TraceId>}
impl QueuedSubmission {
 pub fn trace(&self)->Result<TraceId>{serde_json::from_value(self.invocation.payload["trace_id"].clone()).map_err(|_|Invalid("missing package trace"))}
 pub fn validate(&self,trace:TraceId)->Result<()>{
  identifier(&self.queue_id)?;self.invocation.validate()?;if self.text.trim().is_empty()||self.text.len()>super::host::MAX_PROMPT{return Err(Invalid("invalid queue text"));}
  let envelope:crate::component::Request<serde_json::Value,serde_json::Value>=serde_json::from_value(self.invocation.payload.clone()).map_err(|_|Invalid("invalid queued envelope"))?;
  envelope.validate()?;
  if envelope.trace_id!=trace||!envelope.output_targets.is_empty()||!envelope.input.is_object()||!envelope.config.is_object(){return Err(Invalid("invalid queued envelope"));}
  Ok(())
 }
}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueueItemPreview {pub invocation_id:TraceId,pub position:i64,pub state:String,pub prompt_prefix:String,pub prompt_truncated:bool}
