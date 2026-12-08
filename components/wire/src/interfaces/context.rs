//! Context public shapes. Context assembly and replay interpretation stay local.
use serde::{Serialize,Deserialize};
use serde_json::Value;
use crate::validation::Invalid;
#[path="context_rules.rs"] mod rules;
pub use rules::{request_schema,response_schema,conforms};
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(tag="mode",rename_all="snake_case",deny_unknown_fields)]
pub enum HistoryPolicy {
    Full {},
    Windowed { #[serde(default="recent_default")] recent:u64, #[serde(default="notes_default")] notes:u64 },
}
fn recent_default()->u64{16}
fn notes_default()->u64{128}
impl Default for HistoryPolicy {
    fn default()->Self{Self::Windowed{recent:recent_default(),notes:notes_default()}}
}
#[derive(Clone,Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowRequest {pub recent:u64,pub notes:u64,pub reader:String}
#[derive(Clone,Debug,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowSize {pub items:u64,pub limit:u64,pub bytes:u64}
#[derive(Clone,Debug,PartialEq,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WindowStats {pub recent:WindowSize,pub notes:WindowSize}
pub const MAX_INPUT:usize=16*1024*1024;
pub const MAX_OUTPUT:usize=16*1024*1024;
#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyReference {
 #[schemars(schema_with="identifier_schema")] pub document_id:String,
 #[schemars(range(min=1,max=i64::MAX as u64))] pub revision:u64,
}
pub use super::invocation::Endpoint;
#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Source {pub endpoint:Endpoint,pub config:super::policy::Config}
#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
 #[serde(default)] pub paths:Vec<crate::location::Location>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub window:Option<WindowRequest>,
 pub scope_id:String,#[serde(default)] pub prompt:String,pub policies:Vec<PolicyReference>,
 #[serde(default)] pub additional_instructions:String,
 #[serde(default)] pub instructions:String,
}
#[derive(Debug,Serialize,Deserialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Config {
 pub state:Source,
 #[serde(default,skip_serializing_if="Option::is_none")] pub understanding:Option<Source>,
 #[serde(default,skip_serializing_if="Option::is_none")] pub policy:Option<Source>,
 pub replay_format:String,#[serde(default="conversation_projection")] pub history_projection:String,pub budget_bytes:u64,
 pub max_source_bytes:u64,pub history_page_size:u64,pub max_history_interactions:u64,#[serde(default)] pub source_timeout_seconds:u64,#[serde(default)] pub build_timeout_seconds:u64,
}
/// Admitted Context request. Admission applies the declared omission defaults;
/// immutable access preserves the established named-request invariants.
#[derive(Debug,Serialize)]
#[serde(transparent)]
pub struct Invocation(crate::component::Request<Input,Config>);
impl Invocation {
 pub fn as_inner(&self)->&crate::component::Request<Input,Config> { &self.0 }
 pub fn into_inner(self)->crate::component::Request<Input,Config> { self.0 }
}
impl<'de> Deserialize<'de> for Invocation {
 fn deserialize<D:serde::Deserializer<'de>>(deserializer:D)->Result<Self,D::Error> {
  parse(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
 }
}
impl crate::validation::Validate for Invocation {
 fn validate(&self)->Result<(),Invalid> {
  // All instances have passed admission and cannot be mutated in place.
  Ok(())
 }
}
pub fn parse(mut value:Value)->Result<Invocation,Invalid> {
 crate::correlation::required_trace(&value)?;
 let schema=request_schema();
 if !conforms(&value,&schema) { return Err(Invalid("invalid Context request")); }
 for (key,rule) in schema["properties"]["config"]["properties"].as_object().unwrap() {
  if let Some(default)=rule.get("default") {value["config"].as_object_mut().unwrap().entry(key.clone()).or_insert_with(||default.clone());}
 }
 let request:crate::component::Request<Input,Config> = serde_json::from_value(value)
  .map_err(|_|Invalid("invalid Context shape"))?;
 for source in std::iter::once(&request.config.state).chain(request.config.understanding.iter()).chain(request.config.policy.iter()) {
  if let Some(ssh)=&source.endpoint.ssh {
   crate::validation::Validate::validate(ssh)?;
   super::invocation::absolute(source.endpoint.command.to_str().ok_or(Invalid("UTF-8 command required"))?)?;
  }
  if let Some(client)=&source.endpoint.client {super::invocation::address(client)?;}
  if source.endpoint.discovery.iter().flat_map(|d|d.args.iter().chain(&d.invocation)).any(|a|a.contains('\0')) {return Err(Invalid("invalid endpoint argument"));}
 }
 if let Some(w)=&request.input.window && (w.recent>1000 || w.notes>1000 || !identifier(&w.reader)){return Err(Invalid("invalid history windows"));}
 crate::location::validate_locations(&request.input.paths)?;
 Ok(Invocation(request))
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultData {
 #[schemars(extend("x-max-utf8-bytes" = MAX_OUTPUT))] pub instructions:String,
 #[serde(default,skip_serializing_if="Option::is_none")] pub windows:Option<WindowStats>,
 pub history:Vec<Item>, pub sources:Sources, pub budget:Budget, pub replay:Replay,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sources {
 #[schemars(schema_with="identifier_schema")] pub scope_id:String,
 pub policies:Vec<PolicyReference>,
 #[serde(deserialize_with="Option::deserialize")] #[schemars(required,schema_with="nullable_consolidation_schema")] pub consolidation:Option<Consolidation>,
 pub history:HistoryCoverage,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Consolidation {
 #[schemars(schema_with="identifier_schema")] pub id:String,
 #[schemars(range(min=1,max=i64::MAX as u64))] pub revision:u64,
 pub coverage:Coverage,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
 #[schemars(range(max=i64::MAX as u64))] pub through_ordinal:u64,
 #[serde(deserialize_with="Option::deserialize")] #[schemars(required)]
 #[schemars(schema_with="nullable_identifier_schema")] pub through_interaction_id:Option<String>,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HistoryCoverage {
 #[schemars(range(max=i64::MAX as u64))] pub after_ordinal:u64,
 #[schemars(range(max=i64::MAX as u64))] pub through_ordinal:u64,
 #[schemars(extend("const" = true))] pub complete:bool,
 pub interactions:Vec<Interaction>,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Interaction {
 pub settled:bool,
 #[schemars(schema_with="identifier_schema")] pub id:String,
 #[schemars(range(min=1,max=i64::MAX as u64))] pub ordinal:u64,
 #[schemars(extend("enum" = ["completed","failed","cancelled","limit","unknown"]))] pub outcome:String,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Budget {
 #[schemars(extend("const" = "serialized_utf8_bytes"))] pub unit:String,
 #[schemars(range(min=1,max=MAX_OUTPUT as u64))] pub limit:u64,
 #[schemars(range(min=1,max=MAX_OUTPUT as u64))] pub used:u64,
 #[schemars(range(max=128*1024*1024))] pub source_bytes:u64,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Replay {
 #[schemars(extend("const" = "openai_responses_v1"))] pub format:String,
 #[serde(default="legacy_projection")] #[schemars(extend("enum" = ["execution_replay_v1","conversation_v1"]))] pub projection:String,
 #[schemars(range(max=128*1024*1024))] pub excluded_developer_messages:u64,
 #[schemars(range(max=128*1024*1024))] pub excluded_readable_reasoning:u64,
 pub excluded_interactions:Vec<ExcludedInteraction>,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExcludedInteraction {
 #[schemars(schema_with="identifier_schema")] pub id:String,
 #[schemars(extend("enum" = ["not_completed","history_incomplete"]))] pub reason:String,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(tag="type", deny_unknown_fields)]
pub enum Item {
    #[serde(rename="message")] Message { message: Message },
    #[serde(rename="continuation")] Continuation { continuation: Continuation },
    #[serde(rename="tool_result")] ToolResult {
        #[schemars(length(min=1),extend("x-max-utf8-bytes" = MAX_OUTPUT))] id:String,
        #[serde(deserialize_with="Value::deserialize")] #[schemars(required)] output:Value,
    },
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {
 #[schemars(extend("enum" = ["user","assistant"]))] pub role:String,
 #[schemars(extend("x-max-utf8-bytes" = MAX_OUTPUT))] pub content:String,
}
#[derive(Debug,Deserialize,Serialize,schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Continuation {
 #[schemars(extend("const" = 1))] pub version:u8,
 #[schemars(extend("const" = "openai_responses"))] pub provider:String,
 pub output:Vec<Value>,
}
fn conversation_projection()->String { "conversation_v1".into() }
fn legacy_projection()->String { "execution_replay_v1".into() }
pub type Product=crate::component::Product<ResultData>;
fn identifier_schema(_: &mut schemars::SchemaGenerator)->schemars::Schema {
 serde_json::json!({"type":"string","minLength":1,"x-max-utf8-bytes":256,"format":"no_nul"}).try_into().unwrap()
}
fn nullable_consolidation_schema(_: &mut schemars::SchemaGenerator)->schemars::Schema {
 serde_json::json!({"anyOf":[crate::schemas::generated::<Consolidation>(),{"type":"null"}]}).try_into().unwrap()
}
fn nullable_identifier_schema(generator: &mut schemars::SchemaGenerator)->schemars::Schema {
 serde_json::json!({"anyOf":[identifier_schema(generator),{"type":"null"}]}).try_into().unwrap()
}
fn identifier(s:&str)->bool { !s.is_empty() && s.len()<=256 && !s.contains('\0') }
impl crate::validation::Validate for ResultData {
 fn validate(&self)->Result<(),Invalid> {
  let valid = self.instructions.len()<=MAX_OUTPUT
    && valid_sources(&self.sources) && valid_budget(&self.budget)
    && self.replay.format=="openai_responses_v1"
    && matches!(self.replay.projection.as_str(),"execution_replay_v1"|"conversation_v1")
    && self.replay.excluded_developer_messages<=128*1024*1024
    && self.replay.excluded_readable_reasoning<=128*1024*1024
    && self.replay.excluded_interactions.iter().all(|e| identifier(&e.id)
        && matches!(e.reason.as_str(),"not_completed"|"history_incomplete"))
    && self.history.iter().all(|item|match item {
        Item::Message {message}=> matches!(message.role.as_str(),"user"|"assistant") && message.content.len()<=MAX_OUTPUT,
        Item::Continuation {continuation}=>continuation.version==1 && continuation.provider=="openai_responses",
        Item::ToolResult {id,..}=>!id.is_empty() && id.len()<=MAX_OUTPUT,
    });
  if valid {Ok(())} else {Err(Invalid("invalid Context product"))}
 }
}

pub(crate) fn valid_sources(sources:&Sources)->bool {
    identifier(&sources.scope_id)
    && sources.policies.iter().all(|p| identifier(&p.document_id) && (1..=i64::MAX as u64).contains(&p.revision))
    && sources.consolidation.as_ref().is_none_or(|c|
        identifier(&c.id) && (1..=i64::MAX as u64).contains(&c.revision)
        && c.coverage.through_ordinal<=i64::MAX as u64
        && c.coverage.through_interaction_id.as_ref().is_none_or(|id|identifier(id)))
    && sources.history.complete
    && sources.history.after_ordinal<=i64::MAX as u64
    && sources.history.through_ordinal<=i64::MAX as u64
    && sources.history.interactions.iter().all(|i| identifier(&i.id)
        && (1..=i64::MAX as u64).contains(&i.ordinal)
        && matches!(i.outcome.as_str(),"completed"|"failed"|"cancelled"|"limit"|"unknown"))

}
pub(crate) fn valid_budget(budget:&Budget)->bool {
    budget.unit=="serialized_utf8_bytes"
    && (1..=MAX_OUTPUT as u64).contains(&budget.limit)
    && (1..=MAX_OUTPUT as u64).contains(&budget.used)
    && budget.source_bytes<=128*1024*1024

}


impl crate::validation::Validate for Config {
 fn validate(&self)->Result<(),Invalid> {
  let value=serde_json::to_value(self).map_err(|_|Invalid("invalid Context configuration"))?;
  if conforms(&value,&request_schema()["properties"]["config"]){Ok(())}else{Err(Invalid("invalid Context configuration"))}
 }
}
impl crate::validation::Validate for PolicyReference {
 fn validate(&self)->Result<(),Invalid>{if identifier(&self.document_id)&&self.revision>0&&self.revision<=i64::MAX as u64{Ok(())}else{Err(Invalid("invalid policy reference"))}}
}

// Location data is shared; no organizer identity crosses this boundary.
pub use crate::location::Location;
